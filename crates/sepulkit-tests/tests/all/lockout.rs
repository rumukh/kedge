//! What a device has set going ends together with its rights, and nothing else does. A device that
//! only watches can't get in the way of the others either.

use std::{
    fs,
    time::{Duration, Instant},
};

use ahp_types::{
    actions::{SessionTitleChangedAction, StateAction},
    state::{PendingMessageKind, ToolCallState, TurnState},
};
use sepulkit_link::{
    AGENT_MARK, CALL_MARK, SESSION_MARK,
    devices::Rights,
    extension::{self, CallEnding, CallExtra, HOST, SignIn},
    extensions::{self as link, CommandDone, RunCommand},
    remote::key::DeviceId,
    sources::ADD_SOURCE,
};
use sepulkit_tests::{
    BLOCKS, CODE_WAITS, Flavour, LINGER,
    script::{COMPANIES, call, calls, prompt, say},
};
use serde_json::{Value, json};
use tokio::time::sleep;
use uuid::Uuid;

use crate::{
    cli::{end, start},
    companies::Companies,
    copilot::Copilot,
    extensions::publish,
    imports::{ONLY_WHEN_OPENED, new_log, talk_of, write_a_lot},
    kills::is_unreachable,
    pair::{self, Pair},
    raw::Raw,
    remote::{as_json, fine},
    rig::{
        Follower, Rig, Talk, calls as tool_calls, eventually, is_complete, options, text,
        turn_started,
    },
    versions::start_with_a_long_command,
};

const QUEUED: PendingMessageKind = PendingMessageKind::Queued;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Loss {
    LockedOut,
    /// It still sees everything.
    OnlyWatches,
}

/// Three people work with the same session: one at the server itself, one at a laptop that's about
/// to be lost, and one at a phone.
struct Scene {
    pair: Pair,
    phone: Rig,
    owner: Follower,
    from_laptop: Follower,
    from_phone: Follower,
    talk: Talk,
}

impl Scene {
    async fn new() -> Self {
        Self::with(&[]).await
    }

    async fn with(variables: &[(&str, &str)]) -> Self {
        let (server, line) = pair::server().await;
        server.start_host_with(variables);
        let pair = Pair::between(server, line, Rights::Full).await;
        let phone = Rig::new();
        pair::introduce(&pair.server, &pair.line.address, &phone, Rights::Full).await;
        let mut owner = pair.server.client().await;
        let mut from_laptop = pair.client().await;
        let way = sepulkit_link::remote::reach::Way {
            folder: phone.place.folder.clone(),
            device: pair.way.device.clone(),
        };
        let there = sepulkit_link::client::Target::There(way);
        let mut from_phone = Follower::connect(options(there)).await;
        let talk = owner.new_session(&pair.server).await;
        from_laptop.open(&talk, None).await;
        from_phone.open(&talk, None).await;
        Self {
            pair,
            phone,
            owner,
            from_laptop,
            from_phone,
            talk,
        }
    }

    /// Takes the rights of the laptop away. Returns what has ended because of that.
    fn lose(&self, loss: Loss) -> Value {
        lose(&self.pair.server, &self.pair.laptop_id(), loss)
    }

    fn restart(&self) {
        self.pair.server.kill_host();
        self.pair.server.start_host();
    }

    /// Waits until the tool `block` has begun. Clients see it a moment earlier, and a stop still ends it then.
    async fn until_blocked(&self) {
        let begins = self.pair.server.place.folder.join(BLOCKS);
        eventually("the tool that blocks", || async {
            begins.exists().then_some(())
        })
        .await;
    }

    /// How often these commands have started and ended.
    fn ran<const N: usize>(&self, commands: [&str; N]) -> [(u32, u32); N] {
        let ledger = self.pair.server.ledger();
        commands.map(|id| ledger.get(id).copied().unwrap_or_default())
    }
}

/// What the model was asked about, in this order.
fn asked(server: &Rig) -> Vec<String> {
    let requests = server.requests().into_iter();
    requests.map(|request| request.title).collect()
}

fn lose(server: &Rig, device: &DeviceId, loss: Loss) -> Value {
    let id = device.as_str();
    let mut command = match loss {
        Loss::LockedOut => server.sepulkit(&["devices", "revoke", id]),
        Loss::OnlyWatches => server.sepulkit(&["devices", "rights", id, "view-only"]),
    };
    as_json(&mut command)["ended"].take()
}

/// A prompt that runs a command with the same name.
fn runs(id: &str) -> String {
    let done = format!("{id} is done.");
    prompt(id, &[call("run", json!({ "id": id })), say(&done)])
}

fn ended_in(talk: &Talk, title: &str, turn: bool, prompts: u32, approvals: u32) -> Value {
    json!({
        "sessions": [{
            "session": talk.session,
            "title": title,
            "turn": turn,
            "prompts": prompts,
            "approvals": approvals,
            "background": 0,
        }],
        "signIn": false,
        "update": false,
        "busy": 0,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_lost_device_has_started_ends_and_the_rest_goes_on() {
    for (loss, dies) in [
        (Loss::LockedOut, false),
        (Loss::OnlyWatches, false),
        (Loss::LockedOut, true),
        (Loss::OnlyWatches, true),
    ] {
        println!("{loss:?}, and the host dies right after that: {dies}");
        let mut scene = Scene::new().await;
        scene.pair.server.hold("a");
        let first = match dies {
            // This one doesn't listen when it should stop. Otherwise, the host could get to the next
            // prompt before it dies.
            true => prompt(
                "a",
                &[call("block", json!({ "ms": 60_000 })), say("Never.")],
            ),
            false => runs("a"),
        };
        let sent = scene.from_laptop.prompt(&scene.talk, "a", &first);
        sent.await.unwrap();
        match dies {
            true => scene.until_blocked().await,
            false => scene.pair.server.command("a").await,
        }
        let (laptop, talk) = (&scene.from_laptop, &scene.talk);
        for (client, kind, id) in [
            (laptop, QUEUED, "b"),
            (&scene.owner, QUEUED, "c"),
            (&scene.from_phone, QUEUED, "d"),
            (laptop, PendingMessageKind::Steering, "e"),
        ] {
            client.pending(talk, kind, id, &runs(id)).await.unwrap();
        }

        let ended = scene.lose(loss);
        assert_eq!(ended, ended_in(talk, "a", true, 2, 0));
        if dies {
            scene.restart();
        }
        for id in ["c", "d"] {
            let turn = scene.owner.end_of(&scene.talk, id).await;
            assert!(is_complete(&turn), "{turn:?}");
            assert_eq!(text(&turn), format!("{id} is done."));
        }
        let chat = scene.owner.chat(&scene.talk);
        let turns: Vec<_> = chat.turns.iter().map(|it| (&*it.id, it.state)).collect();
        let complete = TurnState::Complete;
        let expected = [
            ("a", TurnState::Cancelled),
            ("c", complete),
            ("d", complete),
        ];
        assert_eq!(turns, expected);
        assert_eq!(chat.queued_messages.iter().flatten().count(), 0);
        let ran = scene.ran(["a", "b", "c", "d", "e"]);
        let first = (u32::from(!dies), 0);
        assert_eq!(ran, [first, (0, 0), (1, 1), (1, 1), (0, 0)]);
        // Not even the next host has gone on with it.
        assert_eq!(asked(&scene.pair.server), ["a", "c", "c", "d", "d"]);
    }
}

/// `sepulkit` asks once more if the host dies before it has answered. When it says that the device is
/// locked out, nothing of it starts any more.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_dies_during_the_lockout_doesnt_forget_what_to_end() {
    for round in 0..6 {
        let mut scene = Scene::new().await;
        let (laptop, talk) = (&scene.from_laptop, &scene.talk);
        scene.pair.server.hold("a");
        laptop.prompt(talk, "a", &runs("a")).await.unwrap();
        scene.pair.server.command("a").await;
        laptop.pending(talk, QUEUED, "b", &runs("b")).await.unwrap();
        let own = runs("c");
        scene.owner.pending(talk, QUEUED, "c", &own).await.unwrap();

        let id = scene.pair.laptop_id();
        let revoke = ["--on", "server", "devices", "revoke", id.as_str()];
        let revoking = start(&mut scene.phone.sepulkit(&revoke));
        sleep(Duration::from_millis(60 * round)).await;
        scene.restart();
        let mut done = end(revoking);
        if is_unreachable(&done.err) {
            // It had no connection yet, and on a busy computer, the next host takes its time.
            scene.owner.list().await;
            done = end(start(&mut scene.phone.sepulkit(&revoke)));
        }
        assert_eq!(done.code, 0, "{done:?}");
        let before = scene.ran(["a", "b"]);
        let turn = scene.owner.end_of(&scene.talk, "c").await;
        assert!(is_complete(&turn), "{turn:?}");
        println!("round {round}: {before:?}");
        assert_eq!(scene.ran(["a", "b"]), before, "in round {round}");
        let chat = scene.owner.chat(&scene.talk);
        assert_eq!(chat.queued_messages.iter().flatten().count(), 0);
    }
}

/// What the owner has left there goes on. And the end of the others isn't worth a turn.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_lost_device_has_left_in_the_background_ends() {
    for (loss, dies) in [
        (Loss::LockedOut, false),
        (Loss::OnlyWatches, false),
        (Loss::LockedOut, true),
    ] {
        println!("{loss:?}, and the host dies right after that: {dies}");
        let mut scene = Scene::new().await;
        let talk = scene.talk.clone();
        let start = |id: &str, kind: &str| {
            scene.pair.server.hold(id);
            ("run", json!({ "id": id, "background": kind }))
        };
        let mine = prompt("Mine", &[calls([start("mine", "server")]), say("It runs.")]);
        let theirs = calls([start("server", "server"), start("task", "task")]);
        let theirs = prompt("Theirs", &[theirs, say("They run."), say("Never.")]);
        scene.owner.ask(&talk, &mine).await;
        scene.from_laptop.ask(&talk, &theirs).await;
        for id in ["mine", "server", "task"] {
            scene.pair.server.command(id).await;
        }

        let ended = scene.lose(loss);
        let mut expected = ended_in(&talk, "Mine", false, 0, 0);
        expected["sessions"][0]["background"] = json!(2);
        assert_eq!(ended, expected);
        // Whatever has to end does so although nobody lets it go on.
        if dies {
            scene.restart();
        } else {
            scene.pair.server.release("mine");
        }
        let is_over = |it: &Follower| {
            let running = it.extra(&talk).background;
            (it.is_connected && running.iter().all(|it| it.ended.is_some())).then_some(())
        };
        scene.owner.until("the end of all of them", is_over).await;
        sleep(Duration::from_secs(1)).await;
        assert_eq!(
            scene.owner.chat(&talk).turns.len(),
            2,
            "nobody has asked for more"
        );
        let own = (1, u32::from(!dies));
        assert_eq!(scene.ran(["mine", "server", "task"]), [own, (1, 0), (1, 0)]);
        let next = json!(scene.owner.ask(&talk, "Next").await).to_string();
        let said = match dies {
            false => "because the device that had wanted it isn't allowed to do that any more",
            true => "because Sepulkit stopped",
        };
        assert!(next.contains(said), "{next}");
    }
}

/// Its agent has started another one, and has written to one that's busy with something of the owner. All of that was
/// for this device, too.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_agent_of_a_lost_device_has_asked_others_for_ends_as_well() {
    let mut scene = Scene::new().await;
    let server = &scene.pair.server;
    for id in ["mine", "theirs", "look"] {
        server.hold(id);
    }
    let owners = prompt(
        "Mine",
        &[call("run", json!({ "id": "mine" })), say("Mine.")],
    );
    let sent = scene.owner.prompt(&scene.talk, "mine", &owners);
    sent.await.unwrap();
    let own = scene.from_laptop.new_session(server).await;
    let theirs = runs("theirs");
    let sent = scene.from_laptop.prompt(&own, "theirs", &theirs);
    sent.await.unwrap();
    server.command("theirs").await;
    let agent = |arguments: &[&str]| {
        let mut agent = server.sepulkit(arguments);
        agent.env(AGENT_MARK, "1").env(SESSION_MARK, own.name());
        let done = end(start(&mut agent));
        assert_eq!(done.code, 0, "{done:?}");
    };
    let (look, more) = (runs("look"), runs("more"));
    agent(&["new", "--no-wait", "--id", "look", &look]);
    agent(&["prompt", scene.talk.name(), "--no-wait", &more]);
    server.command("look").await;
    server.command("mine").await;

    let ended = scene.lose(Loss::LockedOut);
    assert_eq!(ended["sessions"].as_array().unwrap().len(), 3, "{ended}");
    for id in ["mine", "theirs", "look"] {
        server.release(id);
    }
    let turn = scene.owner.end_of(&scene.talk, "mine").await;
    assert_eq!(text(&turn), "Mine.");
    sleep(Duration::from_secs(2)).await;
    let mut asked = asked(server);
    asked.sort();
    assert_eq!(asked, ["Mine", "Mine", "look", "theirs"]);
}

/// Two people work in the same session, and both have left a script in its background. Each of these starts another
/// agent while a turn is running that has nothing to do with it, and once more after that. Who has only approved a
/// script doesn't answer for what it does.
#[tokio::test(flavor = "multi_thread")]
async fn a_script_has_the_right_of_whoever_has_set_it_going() {
    let mut scene = Scene::new().await;
    let server = &scene.pair.server;
    let (owners, theirs) = (["owners-1", "owners-2"], ["theirs-1", "theirs-2"]);
    let scripts = ["owners", "theirs"];
    for id in scripts
        .iter()
        .chain(&["slow"])
        .chain(&owners)
        .chain(&theirs)
    {
        server.hold(id);
    }
    let leaves = |id: &str, asks: bool| {
        let task = json!({ "id": id, "background": "task", "ask": asks });
        prompt(id, &[call("run", task), say("I'm waiting."), say("Yes.")])
    };
    let sent = leaves("theirs", false);
    let sent = scene.from_laptop.prompt(&scene.talk, "theirs", &sent);
    sent.await.unwrap();
    assert!(is_complete(
        &scene.owner.end_of(&scene.talk, "theirs").await
    ));
    let sent = leaves("owners", true);
    let sent = scene.owner.prompt(&scene.talk, "owners", &sent);
    sent.await.unwrap();
    let question = scene.from_laptop.question(&scene.talk).await;
    let yes = scene.from_laptop.answer(&scene.talk, &question, true, None);
    yes.await.unwrap();
    assert!(is_complete(
        &scene.owner.end_of(&scene.talk, "owners").await
    ));

    let both = |it: &Follower| {
        let running = it.extra(&scene.talk).background;
        let id = |name| {
            let mut running = running.iter();
            let it = running.find(|it| it.command.contains(name))?;
            Some(it.id.clone())
        };
        Some([id("owners")?, id("theirs")?])
    };
    let calls = scene.owner.until("both scripts", both).await;
    let start_with = |call: &str, id: &str| {
        let text = runs(id);
        let mut agent = server.sepulkit(&["new", "--no-wait", "--id", id, &text]);
        agent.env(AGENT_MARK, "1").env(CALL_MARK, call);
        agent.env(SESSION_MARK, scene.talk.name());
        let done = end(start(&mut agent));
        assert_eq!(done.code, 0, "{done:?}");
    };
    let slow = runs("slow");
    let sent = scene.owner.prompt(&scene.talk, "slow", &slow);
    sent.await.unwrap();
    server.command("slow").await;
    start_with(&calls[0], owners[0]);
    start_with(&calls[1], theirs[0]);
    server.release("slow");
    assert!(is_complete(&scene.owner.end_of(&scene.talk, "slow").await));
    start_with(&calls[0], owners[1]);
    start_with(&calls[1], theirs[1]);
    for id in owners.iter().chain(&theirs) {
        server.command(id).await;
    }

    let ended = scene.lose(Loss::LockedOut);
    let sessions = ended["sessions"].as_array().unwrap().iter();
    let others = sessions.filter(|it| it["turn"] == true);
    let mut others: Vec<&str> = others.filter_map(|it| it["title"].as_str()).collect();
    others.sort_unstable();
    assert_eq!(others, theirs, "{ended}");
    for id in scripts.iter().chain(&owners).chain(&theirs) {
        server.release(id);
    }
    for id in owners {
        let talk = Talk::named(id);
        scene.owner.open(&talk, None).await;
        let is_over = |it: &Follower| it.chat(&talk).turns.first().cloned();
        let turn = scene.owner.until("the end of its work", is_over).await;
        assert_eq!(text(&turn), format!("{id} is done."));
    }
}

/// The session hasn't even got it yet.
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_that_waits_for_a_busy_session_never_starts() {
    let mut scene = Scene::new().await;
    // Somebody else has the file for a moment, for example a backup.
    let file = scene.pair.server.lock_file_of(&scene.talk);
    let send = |client: &Follower, channel: &str, action: StateAction| {
        let (client, channel) = (client.client.clone(), channel.to_owned());
        tokio::spawn(async move { client.dispatch(&channel, &action).await })
    };
    let title = SessionTitleChangedAction {
        title: "Mine".into(),
    };
    let title = StateAction::SessionTitleChanged(title);
    let named = send(&scene.owner, &scene.talk.session, title);
    sleep(Duration::from_millis(300)).await;
    let theirs = turn_started("theirs", &prompt("Theirs", &[say("Hi.")]));
    send(&scene.from_laptop, &scene.talk.chat, theirs);
    sleep(Duration::from_millis(300)).await;
    let id = scene.pair.laptop_id();
    let server = &scene.pair.server;
    let revoking = start(&mut server.sepulkit(&["devices", "revoke", id.as_str()]));
    let is_out = async || server.log().contains("a device was removed").then_some(());
    eventually("the lockout", is_out).await;
    drop(file);

    let _ = named.await.unwrap();
    assert_eq!(end(revoking).code, 0);
    let next = scene.owner.ask(&scene.talk, "Next").await;
    assert!(is_complete(&next));
    assert_eq!(asked(&scene.pair.server), ["Next"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_runs_any_more_because_a_lost_device_has_approved_it() {
    for dies in [false, true] {
        let mut scene = Scene::new().await;
        let server = &scene.pair.server;
        server.hold("look");
        let step = calls([
            ("run", json!({ "id": "look", "read_only": true })),
            ("run", json!({ "id": "delete", "ask": true })),
        ]);
        let own = prompt("Clean up", &[step, say("Fine.")]);
        scene.owner.prompt(&scene.talk, "a", &own).await.unwrap();
        let question = scene.from_laptop.question(&scene.talk).await;
        let approved = scene.from_laptop.answer(&scene.talk, &question, true, None);
        approved.await.unwrap();

        let ended = scene.lose(Loss::LockedOut);
        assert_eq!(ended, ended_in(&scene.talk, "Clean up", false, 0, 1));
        match dies {
            true => scene.restart(),
            false => server.release("look"),
        }
        // It's the owner's own turn, so it goes on.
        let turn = scene.owner.end_of(&scene.talk, "a").await;
        assert!(is_complete(&turn), "{turn:?}");
        assert_eq!(text(&turn), "Fine.");
        assert_eq!(scene.ran(["delete"]), [(0, 0)]);
        // It wasn't stopped at the last moment, it has never begun.
        let Some(ToolCallState::Completed(delete)) = tool_calls(&turn.response_parts).nth(1) else {
            panic!("{turn:?}");
        };
        let about: CallExtra = extension::from_meta(delete.meta.as_ref()).unwrap();
        assert_eq!(about.end, Some(CallEnding::NotRun));
    }
}

/// Then the agent does something else for the one who has refused it.
#[tokio::test(flavor = "multi_thread")]
async fn the_agent_doesnt_do_what_a_lost_device_wanted_instead() {
    let mut scene = Scene::new().await;
    let (server, talk) = (&scene.pair.server, scene.talk.clone());
    server.hold("other");
    let steps = [
        call("run", json!({ "id": "delete", "ask": true })),
        call("run", json!({ "id": "other" })),
        say("Never."),
    ];
    let own = prompt("Clean up", &steps);
    scene.owner.prompt(&talk, "a", &own).await.unwrap();
    let question = scene.from_laptop.question(&talk).await;
    let instead = Some("Do the other one.");
    let refused = scene.from_laptop.answer(&talk, &question, false, instead);
    refused.await.unwrap();
    server.command("other").await;
    let next = runs("b");
    scene
        .owner
        .pending(&talk, QUEUED, "b", &next)
        .await
        .unwrap();

    let ended = scene.lose(Loss::LockedOut);
    assert_eq!(ended, ended_in(&talk, "Clean up", true, 0, 0));
    let turn = scene.owner.end_of(&talk, "a").await;
    assert_eq!(turn.state, TurnState::Cancelled);
    assert!(is_complete(&scene.owner.end_of(&talk, "b").await));
    let ran = scene.ran(["delete", "other", "b"]);
    assert_eq!(ran, [(0, 0), (1, 0), (1, 1)]);
}

/// That waits until nothing runs in it any more.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_device_doesnt_delete_a_session_that_still_works() {
    let mut scene = Scene::new().await;
    let talk = scene.talk.clone();
    // This one doesn't listen when somebody wants it to stop.
    let step = call("block", json!({ "ms": 5_000 }));
    let own = prompt("Work", &[step, say("Never.")]);
    scene.owner.prompt(&talk, "a", &own).await.unwrap();
    scene.until_blocked().await;
    let ask = |method: &'static str| {
        let laptop = scene.from_laptop.client.clone();
        let about = json!({ "channel": talk.session });
        async move { laptop.request::<Value>(method, about).await }
    };
    tokio::spawn(ask("disposeSession"));
    // As soon as that has begun, nobody can open it any more.
    let has_begun = async || ask("subscribe").await.is_err().then_some(());
    eventually("the deletion", has_begun).await;
    scene.lose(Loss::LockedOut);

    let turn = scene.owner.end_of(&talk, "a").await;
    assert_eq!(turn.state, TurnState::Cancelled);
    assert!(is_complete(&scene.owner.ask(&talk, "Next").await));
    assert_eq!(scene.owner.list().await.len(), 1);
}

/// Whoever has the code could sign the host in to their own account later.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_device_doesnt_sign_the_host_in() {
    let folder = tempfile::tempdir().unwrap();
    let code = folder.path().join("code");
    fs::write(&code, "").unwrap();
    let mut scene = Scene::with(&[(CODE_WAITS, code.to_str().unwrap())]).await;
    let sign_in = |it: &Follower| Some(it.mirror.host.as_ref()?.sign_in.clone());
    let ask = async |client: &Follower| {
        let begun = client
            .client
            .request::<Value>(extension::SIGN_IN, json!({ "channel": HOST }));
        begun.await.unwrap();
    };
    ask(&scene.from_laptop).await;
    let has_code = |it: &Follower| matches!(sign_in(it)?, SignIn::Waiting { .. }).then_some(());
    scene.owner.until("the code", has_code).await;
    let ended = scene.lose(Loss::LockedOut);
    let expected = json!({ "sessions": [], "signIn": true, "update": false, "busy": 0 });
    assert_eq!(ended, expected);

    let signed_out = SignIn::SignedOut { problem: None };
    let is_out = |it: &Follower| (sign_in(it)? == signed_out).then_some(());
    scene.owner.until("the end of that", is_out).await;
    fs::remove_file(&code).unwrap();
    sleep(Duration::from_secs(1)).await;
    scene.owner.list().await;
    assert_eq!(sign_in(&scene.owner), Some(signed_out));
    ask(&scene.owner).await;
    let is_in = |it: &Follower| matches!(sign_in(it)?, SignIn::SignedIn { .. }).then_some(());
    scene.owner.until("the owner's own sign-in", is_in).await;
}

/// The host asks the company first whether the key is right, and until then, a lot can happen. Whoever answers as the
/// model decides what runs here.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_device_adds_no_source_of_models() {
    let key = "sk-ant-api03-q7Zr_0mXw4TbN9cLhV2sYdKe8uJfGa1PoRi5";
    let companies = Companies::new(&[key]);
    for loss in [Loss::LockedOut, Loss::OnlyWatches] {
        let mut scene = Scene::with(&[(COMPANIES, &companies.address)]).await;
        companies.be_silent(true);
        let before = companies.asked().len();
        let laptop = scene.from_laptop.client.clone();
        let adding = tokio::spawn(async move {
            let params = json!({ "channel": HOST, "source": "anthropic", "key": key });
            laptop.request::<Value>(ADD_SOURCE, params).await
        });
        eventually("the question", || async {
            (companies.asked().len() > before).then_some(())
        })
        .await;
        scene.lose(loss);
        companies.be_silent(false);
        // Whoever is locked out hears nothing more at all.
        if loss == Loss::OnlyWatches {
            let refused = adding.await.unwrap().unwrap_err().to_string();
            assert!(refused.contains("may only watch"), "{refused}");
        }
        // Everything that the host has to do with it is over by now: it can add the same for somebody else.
        let params = json!({ "channel": HOST, "source": "openrouter", "key": "sk-or-wrong" });
        let wrong = scene.owner.client.request::<Value>(ADD_SOURCE, params);
        wrong.await.unwrap_err();
        let folder = &scene.pair.server.place.folder;
        assert!(!folder.join("source-keys.json").exists(), "{loss:?}");
        let has_state = |it: &Follower| it.mirror.host.clone();
        let host = scene.owner.until("the state", has_state).await;
        assert_eq!(host.sources, [], "{loss:?}");
    }
}
/// It would only change when somebody else's command has ended. Nobody knows what's in that version,
/// and it would stay.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_device_doesnt_change_sepulkit_any_more() {
    for has_agent in [false, true] {
        let (server, line) = pair::supervised_server().await;
        server.add_version("second", Flavour::Good);
        let (mut owner, talk) = start_with_a_long_command(&server).await;
        let pair = Pair::between(server, line, Rights::Full).await;
        let mut from_laptop = pair.client().await;
        let (id, expected) = match has_agent {
            false => {
                let id = from_laptop.want("second", None).await;
                let ended = json!({
                    "sessions": [], "signIn": false, "change": "second", "update": false, "busy": 0,
                });
                (id, ended)
            }
            true => {
                let other = from_laptop.new_session(&pair.server).await;
                pair.server.hold("build");
                let build = runs("build");
                from_laptop.prompt(&other, "build", &build).await.unwrap();
                pair.server.command("build").await;
                // `sepulkit handover` runs here, whoever has told the agent to do that.
                let id = owner.want("second", Some(&other)).await;
                let mut ended = ended_in(&other, "build", true, 0, 0);
                ended["sessions"][0]["change"] = json!("second");
                (id, ended)
            }
        };
        owner.is_asked().await;
        let ended = lose(&pair.server, &pair.laptop_id(), Loss::LockedOut);
        assert_eq!(ended, expected);

        assert!(owner.end(id).await.problem.is_some());
        pair.server.release("long");
        assert!(is_complete(&owner.end_of(&talk, "long").await));
        assert_eq!(owner.version(), "first");
        // The owner can still have it.
        let id = owner.want("second", None).await;
        assert_eq!(owner.end(id).await.problem, None);
    }
}

/// They'd start when the owner goes on with the session some day.
#[tokio::test(flavor = "multi_thread")]
async fn prompts_in_a_closed_session_are_found_as_well() {
    let mut scene = Scene::new().await;
    let (laptop, talk) = (&scene.from_laptop, scene.talk.clone());
    scene.pair.server.hold("a");
    laptop.prompt(&talk, "a", &runs("a")).await.unwrap();
    scene.pair.server.command("a").await;
    let [theirs, own] = ["b", "c"].map(runs);
    laptop.pending(&talk, QUEUED, "b", &theirs).await.unwrap();
    scene.owner.pending(&talk, QUEUED, "c", &own).await.unwrap();
    scene.owner.stop(&talk, "a").await.unwrap();
    let stopped = scene.owner.end_of(&talk, "a").await;
    assert_eq!(stopped.state, TurnState::Cancelled);
    let Scene {
        pair,
        phone: _phone,
        owner,
        from_laptop,
        from_phone,
        ..
    } = scene;
    drop((owner, from_laptop, from_phone));
    // Nothing is running there, so the next host doesn't open it.
    pair.server.kill_host();
    pair.server.start_host();

    let told = fine(&mut pair.server.sepulkit(&["devices", "revoke", "laptop"]));
    let ending = &talk.session[talk.session.len() - 8..];
    let expected = format!(
        "laptop is locked out now.\nWhat laptop had started has ended:\n  \
         a ({ending}): 1 waiting prompt was removed\n"
    );
    assert_eq!(told, expected);
    let mut owner = pair.server.client().await;
    owner.open(&talk, None).await;
    assert!(is_complete(&owner.ask(&talk, "Go on").await));
    assert!(is_complete(&owner.end_of(&talk, "c").await));
    assert_eq!(pair.server.ledger().get("b"), None);
}

/// It does what somebody has asked for, but maybe not at once.
const SENDER: &str = r#"
import { extension, sleep } from "sepulkit";

export default extension({
  name: "sender",
  description: "Sends prompts.",
  needs: { folders: { ".": { access: "write", why: "Leaves a note" } } },
  commands: {
    now: { title: "Now", run: (text, { prompt }) => prompt(text) },
    later: {
      title: "Later",
      run: async (text, { prompt, session }) => {
        await session.writeFile("waits.txt", text);
        while (!(await session.readFile("go.txt").catch(() => ""))) await sleep(50);
        await session.writeFile("late.txt", text);
        await prompt(text);
      },
    },
  },
});
"#;

#[tokio::test(flavor = "multi_thread")]
async fn extensions_do_nothing_more_for_a_lost_device() {
    let server = Rig::with_extensions();
    let line = pair::only_way_to(&server, json!({})).await;
    server.start_host();
    let pair = Pair::between(server, line, Rights::Full).await;
    let server = &pair.server;
    let mut owner = server.client().await;
    let laptop = pair.client().await;
    let trust = json!({ "channel": HOST, "folder": server.project(), "trusted": true });
    let trusted = owner.ask_host::<Value>(extension::TRUST_FOLDER, trust);
    trusted.await.unwrap();
    let talk = owner.new_session(server).await;
    server.file("sender.ts", SENDER);
    let publish = prompt("Tools", &[publish("sender.ts"), say("Done.")]);
    owner.prompt(&talk, "publish", &publish).await.unwrap();
    let question = owner.question(&talk).await;
    owner.answer(&talk, &question, true, None).await.unwrap();
    assert_eq!(text(&owner.end_of(&talk, "publish").await), "Done.");

    server.hold("own");
    owner.prompt(&talk, "own", &runs("own")).await.unwrap();
    server.command("own").await;
    let command = |command: &str, text: &str| RunCommand {
        id: Uuid::now_v7(),
        channel: talk.session.clone(),
        extension: "sender".into(),
        command: command.into(),
        text: text.into(),
        confirmed: None,
    };
    let now = laptop.ask_host::<CommandDone>(link::RUN_COMMAND, command("now", "One"));
    now.await.unwrap();
    let (client, later) = (laptop.client.clone(), command("later", "Two"));
    tokio::spawn(async move { client.request::<Value>(link::RUN_COMMAND, later).await });
    let waits = server.project().join("waits.txt");
    eventually("the command that waits", || async {
        waits.exists().then_some(())
    })
    .await;

    let ended = lose(server, &pair.laptop_id(), Loss::LockedOut);
    assert_eq!(ended, ended_in(&talk, "Tools", false, 1, 0));
    // Now it could go on. It would only take a moment.
    server.file("go.txt", "Go");
    sleep(Duration::from_secs(1)).await;
    server.release("own");
    assert!(is_complete(&owner.end_of(&talk, "own").await));
    assert!(is_complete(&owner.ask(&talk, "Last").await));
    let turns = owner.chat(&talk).turns.len();
    assert_eq!(turns, 3, "{:?}", owner.chat(&talk).turns);
    assert!(!server.project().join("late.txt").exists());
}

/// Otherwise, there would be work without end for the session, and everybody would wait for that.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_never_hears_of_those_who_dont_follow_it() {
    let (server, line) = pair::server().await;
    server.start_host_with(&[(LINGER, "300")]);
    let pair = Pair::between(server, line, Rights::ViewOnly).await;
    let mut owner = pair.server.client().await;
    let talk = owner.new_session(&pair.server).await;
    owner.ask(&talk, "Hi").await;
    drop(owner);

    let mut raw = Raw::over(pair.knock().await);
    raw.hello(&[]).await;
    let start = Instant::now();
    // It's closed when it has had nothing to do for a while.
    while !pair.server.log().contains("closed a session") {
        for channel in [&talk.session, &talk.chat] {
            raw.notify("unsubscribe", json!({ "channel": channel }))
                .await;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "it's still open");
        sleep(Duration::from_millis(20)).await;
    }
}

/// While a session is imported, everything that somebody wants from it has to wait.
#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_cant_let_too_much_wait_for_a_session() {
    let copilot = Copilot::new();
    let server = Rig::with_copilot(copilot.home());
    let line = pair::only_way_to(&server, json!({ ONLY_WHEN_OPENED: false })).await;
    let mut log = new_log(&copilot, &server, 1);
    for _ in 0..3 {
        write_a_lot(&mut log);
    }
    log.prompt("Hi");
    let talk = talk_of(&log);
    server.start_host();
    let pair = Pair::between(server, line, Rights::ViewOnly).await;
    let mut viewer = pair.client().await;
    viewer.open(&talk, Some(1)).await;

    let mut raw = Raw::over(pair.knock().await);
    raw.hello(&[]).await;
    let long = "x".repeat(900_000);
    for _ in 0..20 {
        let panel = format!("x-sepulkit-panel:/todo/{long}/{}", log.id);
        raw.notify("unsubscribe", json!({ "channel": panel })).await;
    }
    // Each time, it wants something else and goes away before it's there.
    for _ in 0..20 {
        let mut raw = Raw::over(pair.knock().await);
        let branch = |_| format!("{}/x-sepulkit-branch/{}", talk.chat, Uuid::new_v4());
        let params = json!({
            "channel": "ahp-root://",
            "protocolVersions": ["1.1.0"],
            "clientId": raw.name,
            "initialSubscriptions": (0..60).map(branch).collect::<Vec<_>>(),
        });
        let hello = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": params });
        raw.send(&hello.to_string()).await;
    }
    let arrival = |log: &str| {
        let line = log
            .lines()
            .find(|line| line.contains("a session has arrived"))?;
        let (_, waiting) = line.split_once("waiting=")?;
        waiting.split_whitespace().next()?.parse::<usize>().ok()
    };
    assert_eq!(arrival(&pair.server.log()), None, "the import was too fast");
    viewer.until_imported(&talk).await;
    // A thread of its own writes the log, so clients can hear of it first.
    let has_arrived = || async { arrival(&pair.server.log()) };
    let waiting = eventually("the arrival in the log", has_arrived).await;
    println!("{waiting} were waiting");
    assert!((1..=100).contains(&waiting), "{waiting}");
}

/// What hangs behind a busy session has a limit for each device, whatever it is.
#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_waits_when_too_much_of_it_does() {
    let pair = Pair::with_rights(Rights::ViewOnly).await;
    let mut owner = pair.server.client().await;
    let talk = owner.new_session(&pair.server).await;
    owner.ask(&talk, "Hi").await;
    let mut viewers = Vec::new();
    for _ in 0..51 {
        let mut raw = Raw::over(pair.knock().await);
        raw.hello(&[&talk.session, &talk.chat]).await;
        viewers.push(raw);
    }

    // Somebody else has the file for a moment, so the session is stuck for five seconds.
    let file = pair.server.lock_file_of(&talk);
    let (client, chat) = (owner.client.clone(), talk.chat.clone());
    let next = turn_started("next", "Next");
    let next = tokio::spawn(async move { client.dispatch(&chat, &next).await });
    sleep(Duration::from_millis(300)).await;
    let mut last = viewers.pop().unwrap();
    for viewer in &mut viewers {
        for channel in [&talk.session, &talk.chat] {
            let channel = json!({ "channel": channel });
            viewer.notify("unsubscribe", channel).await;
        }
    }
    sleep(Duration::from_millis(500)).await;
    let list = json!({ "channel": "ahp-root://" });
    let mut asking = tokio::spawn(async move { last.request("listSessions", list).await });
    let early = tokio::time::timeout(Duration::from_secs(1), &mut asking).await;
    assert!(early.is_err(), "it has a hundred things under way");
    drop(file);
    let list = asking.await.unwrap();
    assert!(list["error"].is_null(), "{list}");
    next.await.unwrap().unwrap();
}
