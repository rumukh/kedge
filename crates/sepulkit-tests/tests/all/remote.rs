//! Working with the sessions on another device. The two are on this computer, with a network between
//! them that breaks when a test wants it to.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
        mpsc::channel,
    },
    time::{Duration, Instant},
};

use ahp_types::{
    errors::{ahp_error_codes::PERMISSION_DENIED, json_rpc_error_codes::INVALID_PARAMS},
    state::ResponsePart,
};
use base64::{Engine, prelude::BASE64_STANDARD};
use sepulkit_link::{
    ask, changes,
    choices::CHOOSE,
    client::{Event, Failure, NOT_WELCOME, Target},
    devices::{
        CHANGE_DEVICE, DEVICES, PAIR, PairingCode, REMOVE_DEVICE, Rights, STOP_PAIRING,
        StartPairing,
    },
    extension::{self, HOST, ImageExtra, ReadImage, SignIn, SmallerImage},
    extensions::{self, EXTENSIONS, Panel},
    files,
    remote::{
        address::Address,
        key::DeviceKey,
        known::Known,
        pairing::{self, own_name},
        reach::{Way, knock},
    },
    sources::{ADD_SOURCE, FIND_MODELS, REMOVE_SOURCE, TRY_SOURCE},
    versions, web,
};
use sepulkit_tests::script::{Step, call, prompt, say};
use serde_json::{Value, json};
use tokio::{
    task::JoinSet,
    time::{sleep, timeout},
};

use crate::{
    cli::{Done, end, start},
    copilot::{Copilot, drawn},
    imports::{ONLY_WHEN_OPENED, ask_an_agent, new_log},
    pair::{self, Pair, Weather},
    raw::Raw,
    rig::{Follower, Rig, end_of, eventually, is_complete, options, text, turn_started},
};

pub fn run(command: &mut Command) -> Done {
    end(start(command))
}

/// For everything that has to work.
pub fn fine(command: &mut Command) -> String {
    let done = run(command);
    assert_eq!(done.code, 0, "{command:?}: {done:?}");
    done.out
}

pub fn as_json(command: &mut Command) -> Value {
    serde_json::from_str(&fine(command.arg("--json"))).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn two_commands_pair_two_devices() {
    let (server, line) = pair::server().await;
    server.start_host();
    let laptop = Rig::new();
    let mut showing = start(&mut server.sepulkit(&["pair"]));
    let out = BufReader::new(showing.stdout.take().unwrap()).lines();
    let mut out = out.map(Result::unwrap);
    let command = out.find(|line| line.trim_start().starts_with("sepulkit pair "));
    let command = command.unwrap();
    let address = command.trim().strip_prefix("sepulkit pair ").unwrap();
    assert_eq!(address, line.address.to_string());
    let code = out.find(|line| line.starts_with("  ")).unwrap();
    let code = code.trim();

    // Whoever makes a mistake hears it at once.
    let typo = match code.strip_prefix('A') {
        Some(rest) => format!("B{rest}"),
        None => format!("A{}", &code[1..]),
    };
    let wrong = run(&mut laptop.sepulkit(&["pair", address, &typo]));
    assert_eq!(wrong.code, 1, "{wrong:?}");
    assert!(wrong.err.contains("typo"), "{wrong:?}");

    // Nobody else at the laptop gets to see the code, and it doesn't matter how it's written.
    let spoken = code.to_lowercase().replace('-', " ");
    let mut pairing = laptop.sepulkit(&["pair", address]);
    let mut pairing = start(pairing.stdin(Stdio::piped()));
    writeln!(pairing.stdin.take().unwrap(), "{spoken}").unwrap();
    let paired = end(pairing);
    let name = own_name();
    assert!(
        paired.out.contains(&format!("Paired with {name}.")),
        "{paired:?}"
    );
    assert!(end_of(&mut showing).success());
    assert!(out.any(|line| line.contains("is paired now")));

    let other = Rig::new();
    let late = run(&mut other.sepulkit(&["pair", address, code]));
    assert_eq!(late.code, 1, "{late:?}");
    assert!(late.err.contains("already used this code"), "{late:?}");

    let here = as_json(&mut laptop.sepulkit(&["devices"]));
    let known = &here["canBeControlled"][0];
    assert_eq!(known["name"], *name);
    assert_eq!(known["isThere"], true, "{here}");
    let there = as_json(&mut server.sepulkit(&["devices"]));
    let known = &there["canConnect"]["devices"];
    assert_eq!(known.as_array().unwrap().len(), 1);
    assert_eq!(
        (&known[0]["name"], &known[0]["rights"]),
        (&json!(name), &json!("full"))
    );

    fine(&mut laptop.sepulkit(&["devices", "rename", &name, "server"]));
    fine(&mut laptop.sepulkit(&["--on", "server", "list"]));
    fine(&mut server.sepulkit(&["devices", "revoke", &name]));
    let locked_out = run(&mut laptop.sepulkit(&["--on", "server", "list"]));
    assert_eq!(locked_out.code, 1, "{locked_out:?}");
}

/// A command ends as soon as it has printed everything. The next one still has to know where the
/// server is now.
#[tokio::test(flavor = "multi_thread")]
async fn even_a_short_command_remembers_new_addresses() {
    let pair = Pair::new().await;
    let known = || {
        let known = Known::new(&pair.laptop.place.folder).get(&pair.way.device);
        known.unwrap().unwrap().addresses
    };
    let (old, new) = (pair.line.address.clone(), Address::new("server.example", 1));
    assert_eq!(known(), std::slice::from_ref(&old));
    let mut settings = pair::settings_of(&pair.server);
    settings["network_announce"] = json!([new, old]);
    pair.server.kill_host();
    pair.server.set(&settings);
    pair.server.start_host();
    // Another program is changing the list until this command has printed something. So it can't
    // save anything before that.
    let list = Known::new(&pair.laptop.place.folder);
    let (tell, is_busy) = channel();
    let (end_it, may_end) = channel::<()>();
    let other = std::thread::spawn(move || {
        list.change(|_| {
            tell.send(()).unwrap();
            let _ = may_end.recv();
        })
    });
    is_busy.recv().unwrap();
    let mut command = start(&mut pair.sepulkit(&["devices"]));
    let mut out = BufReader::new(command.stdout.take().unwrap()).lines();
    assert!(out.next().unwrap().unwrap().starts_with("These can work"));
    sleep(Duration::from_millis(200)).await;
    drop(end_it);
    other.join().unwrap().unwrap();
    out.for_each(drop);
    assert!(end_of(&mut command).success());
    // The one that has worked stays the first one.
    assert_eq!(known(), [old, new]);
}

/// Whoever knows how to use `sepulkit` also knows how to use it for another device.
#[tokio::test(flavor = "multi_thread")]
async fn every_command_works_for_another_device() {
    let (server, line) = pair::server().await;
    let project = server.project();
    let home = project.parent().unwrap().to_str().unwrap();
    server.start_host_with(&[("HOME", home), ("USERPROFILE", home)]);
    let pair = Pair::between(server, line, Rights::Full).await;
    let sepulkit = |arguments: &[&str]| run(&mut pair.sepulkit(arguments));
    let fine = |arguments: &[&str]| fine(&mut pair.sepulkit(arguments));
    let json = |arguments: &[&str]| as_json(&mut pair.sepulkit(arguments));

    // There's no current folder over there, and paths start in the home folder.
    let unclear = sepulkit(&["new"]);
    assert_eq!(unclear.code, 1);
    assert!(
        unclear.err.contains("Which folder on server?"),
        "{unclear:?}"
    );
    // Many shells replace `~` by the home folder of this device.
    let replaced = std::env::home_dir().unwrap().join("nowhere");
    for folder in ["~/nowhere", replaced.to_str().unwrap()] {
        let missing = sepulkit(&["new", "--folder", folder]);
        assert!(
            missing.err.contains("no folder ~/nowhere on server"),
            "{missing:?}"
        );
    }
    let nothing = sepulkit(&[]);
    assert!(nothing.err.contains("no sessions on server"), "{nothing:?}");
    let session = fine(&["new", "--folder", "~/project"]).trim().to_owned();
    let second = fine(&["new", "--folder", "project", "Hello there"]);
    assert_eq!(second, "Deterministic echo: Hello there\n\n");
    let listed = fine(&["list"]);
    let folder = files::real_path(&project).unwrap();
    assert_eq!(listed.lines().count(), 2, "{listed}");
    assert!(
        listed.contains(&format!("({})", folder.display())),
        "{listed}"
    );
    fine(&["delete", "Hello there"]);
    fine(&["rename", &session, "The", "work"]);
    assert_eq!(json(&["list"])[0]["title"], "The work");

    // Somebody has to approve something, and the hint is something to copy.
    let write = prompt(
        "Write",
        &[call("write", json!({ "path": "a.txt", "content": "new" }))],
    );
    let asked = sepulkit(&["prompt", "The work", &write]);
    assert_eq!(asked.code, 3);
    let call_id = json(&["question", "last"])["call"]
        .as_str()
        .unwrap()
        .to_owned();
    let hint = format!("To allow it:  sepulkit --on server approve {session} --call {call_id}");
    assert!(asked.err.contains(&hint), "{asked:?}");
    fine(&["approve", &session, "--call", &call_id]);
    fine(&["wait", &session]);
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "new"
    );
    let more = json!({ "path": "a.txt", "content": "Another line.\n".repeat(100) });
    let asked = sepulkit(&["prompt", &session, &prompt("More", &[call("write", more)])]);
    assert_eq!(asked.code, 3);
    let hint = "`sepulkit --on server question` shows the rest.";
    assert!(asked.err.contains(hint), "{asked:?}");
    fine(&["deny", &session, "not", "again"]);
    fine(&["wait", &session]);
    let show = fine(&["show", &session, "--all"]);
    assert!(show.contains("It wasn't allowed."), "{show}");

    let trust = fine(&["trust", "~/project"]);
    assert_eq!(trust, format!("Trusted: {}\n", folder.display()));
    fine(&["prompt", &session, &write]);
    fine(&["untrust", "project"]);
    assert_eq!(json(&["status"])["host"]["trustedFolders"], json!([]));
    // A folder that's gone could come back with something else in it.
    let gone = project.parent().unwrap().join("gone");
    std::fs::create_dir(&gone).unwrap();
    fine(&["trust", "~/gone"]);
    std::fs::remove_dir(&gone).unwrap();
    fine(&["untrust", replaced.with_file_name("gone").to_str().unwrap()]);
    assert_eq!(json(&["status"])["host"]["trustedFolders"], json!([]));

    // An agent that works for long, and prompts that wait for it.
    let long = prompt(
        "Long",
        &[call("run", json!({ "id": "long", "ms": 60_000 }))],
    );
    fine(&["prompt", &session, "--no-wait", &long]);
    pair.server.command("long").await;
    for text in ["one", "two", "three"] {
        fine(&["prompt", &session, "--no-wait", "--id", text, text]);
    }
    fine(&["queue", &session, "order", "three", "one"]);
    fine(&["queue", &session, "remove", "two"]);
    assert_eq!(fine(&["queue", &session]), "1. three\n2. one\n");
    fine(&["stop", &session]);
    fine(&["queue", &session, "start", "three"]);
    fine(&["wait", &session]);
    let shown = json(&["show", &session, "--turns", "2"]);
    let texts = shown["turns"].as_array().unwrap().iter();
    let texts: Vec<_> = texts.map(|turn| turn["message"]["text"].clone()).collect();
    assert_eq!(texts, ["three", "one"]);

    let fails = Step {
        fail: 1,
        error: Some(sepulkit_tests::script::Failure::Rejected(
            "It's the test.".into(),
        )),
        ..say("Now it works.")
    };
    assert_eq!(
        sepulkit(&["prompt", &session, &prompt("Fail", &[fails])]).code,
        4
    );
    assert_eq!(fine(&["resume", &session]), "Now it works.\n\n");
    let print = prompt("Print", &[call("print", json!({ "bytes": 200_000 }))]);
    fine(&["prompt", &session, &print]);
    assert!(fine(&["output", &session]).len() > 200_000);
    let list = fine(&["output", &session, "--list"]);
    assert!(
        list.lines().next().unwrap().ends_with("  Print something"),
        "{list}"
    );

    let models = fine(&["model", "--session", &session, "scripted-small"]);
    assert!(models.contains("* scripted-small"), "{models}");

    // Without a command, it's the latest session of all.
    let mut talk = pair.sepulkit(&[]);
    let mut talk = start(talk.stdin(Stdio::piped()));
    let lines = "Hi\n/wait\n/new\nAnother one\n";
    talk.stdin
        .take()
        .unwrap()
        .write_all(lines.as_bytes())
        .unwrap();
    let talk = end(talk);
    assert_eq!(talk.code, 0, "{talk:?}");
    let head = format!(
        "The work in {} on server, with scripted-small",
        folder.display()
    );
    assert!(talk.out.contains(&head), "{talk:?}");
    assert!(
        talk.out.contains("Deterministic echo: Another one"),
        "{talk:?}"
    );
    assert_eq!(json(&["list"]).as_array().unwrap().len(), 2);

    let status = fine(&["status"]);
    assert!(
        status.starts_with("The host on server is running"),
        "{status}"
    );
    fine(&["sign-out"]);
    fine(&["stop-host"]);
    assert_eq!(pair.server.wait_for_end(), Some(0));
    let gone = sepulkit(&["list"]);
    assert_eq!(gone.code, 1);
    assert!(gone.err.contains("Can't reach server"), "{gone:?}");
}

/// Nothing is special about the sessions of Copilot there, nor about what their sub-agents did.
#[tokio::test(flavor = "multi_thread")]
async fn imported_sessions_work_from_another_device() {
    let copilot = Copilot::new();
    let server = Rig::with_copilot(copilot.home());
    let line = pair::only_way_to(&server, json!({})).await;
    let mut log = new_log(&copilot, &server, 1);
    ask_an_agent(&mut log);
    log.prompt("Thanks");
    server.start_host();
    let pair = Pair::between(server, line, Rights::ViewOnly).await;
    let sepulkit = |arguments: &[&str]| run(&mut pair.sepulkit(arguments));
    let fine = |arguments: &[&str]| fine(&mut pair.sepulkit(arguments));

    let agents = fine(&["agents", "Session 1"]);
    assert!(agents.ends_with("  The one who looks\n"), "{agents}");
    let shown = fine(&["show", "Session 1", "--agent", "looks"]);
    assert!(shown.starts_with("> Look.\n"), "{shown}");
    let list = fine(&["output", "Session 1", "--list"]);
    let (id, _) = list.split_once("  ").unwrap();
    let output = fine(&["output", "Session 1", id]);
    assert!(output.ends_with("\n\nI see.\n"), "{list}{output}");
    let folder = pair.server.project().join("other");
    std::fs::create_dir(&folder).unwrap();
    let folder = files::real_path(&folder).unwrap();
    let to_other = ["move", "Session 1", folder.to_str().unwrap()];
    for forbidden in [&to_other[..], &["import"]] {
        let refused = sepulkit(forbidden);
        assert!(refused.err.contains("may only watch"), "{refused:?}");
    }

    let laptop = pair.laptop_id();
    let allow = ["devices", "rights", laptop.as_str(), "full"];
    self::fine(&mut pair.server.sepulkit(&allow));
    let report = fine(&["import"]);
    assert!(report.starts_with("1 session of Copilot."), "{report}");
    let moved = format!("The agent works in {} now.\n", folder.display());
    assert_eq!(fine(&to_other), moved);
    let answer = fine(&["prompt", "Session 1", "Go on"]);
    assert_eq!(answer, "Deterministic echo: Go on\n\n");
}

/// A script can be quick, and it can do several things at once. That mustn't look like somebody who
/// tries to break in.
#[tokio::test(flavor = "multi_thread")]
async fn many_commands_in_a_row_all_get_through() {
    let pair = Pair::new().await;
    // As far away as a server in the same country.
    let far = Duration::from_millis(15);
    pair.line.set(Weather::Slow(far, 10_000_000));
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| (0..15).for_each(|_| drop(fine(&mut pair.sepulkit(&["list"])))));
        }
    });
    let log = pair.server.log();
    let count = |text: &str| log.matches(text).count();
    assert_eq!(count("there are too many strangers"), 0);
    let wasted = count("turned a stranger away");
    println!("{wasted} of the tries were for nothing");
    assert!(wasted < 45, "{wasted}");
}

/// Everything that somebody can ask a host for, except for what those who only watch may do.
const FORBIDDEN: [&str; 44] = [
    "createSession",
    "disposeSession",
    "resolveSessionConfig",
    "resourceList",
    "resourceResolve",
    extension::ADD_FILE,
    extension::DISPATCH,
    extension::FIND_FILES,
    extension::IMPORT,
    extension::MOVE_SESSION,
    extension::SIGN_IN,
    extension::SIGN_OUT,
    extension::STOP_HOST,
    extension::TRUST_FOLDER,
    extension::USE_MODEL,
    CHOOSE,
    PAIR,
    STOP_PAIRING,
    CHANGE_DEVICE,
    REMOVE_DEVICE,
    ADD_SOURCE,
    FIND_MODELS,
    REMOVE_SOURCE,
    TRY_SOURCE,
    changes::UNDO,
    extensions::CHANGE_EXTENSION,
    extensions::EXTENSION_LOG,
    extensions::EXTENSION_SOURCE,
    extensions::EXTENSION_VERSIONS,
    extensions::PANEL_EVENT,
    extensions::PUBLISH_EXTENSION,
    extensions::RENDER,
    extensions::RUN_COMMAND,
    extensions::SET_SECRET,
    extensions::SHOW_ROWS,
    versions::CHANGE_VERSION,
    versions::DECIDE_CHANGE,
    versions::LOOK_FOR_UPDATE,
    versions::UPDATE,
    versions::WINDOW_WORKS,
    ask::ASK,
    web::OPEN_PAGE,
    web::SEARCH_WEB,
    // Whatever comes next isn't allowed either, unless somebody says so.
    "x-sepulkit/somethingNew",
];

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_only_watches_sees_everything_and_changes_nothing() {
    let (server, line) = pair::server().await;
    server.start_host_with(&[(sepulkit_tests::SIGN_IN_FIRST, "1")]);
    let pair = Pair::between(server, line, Rights::ViewOnly).await;
    let mut owner = pair.server.client().await;
    let mut viewer = pair.client().await;
    let first = viewer.events.first();
    let rights = |event: &Event| match event {
        Event::Connected { host, .. } => Some(host.rights),
        _ => None,
    };
    assert_eq!(
        first.and_then(rights).or(Some(Rights::ViewOnly)),
        Some(Rights::ViewOnly)
    );

    // Whoever has the code could sign the host in to their own account.
    let sign_in = |it: &Follower| Some(it.mirror.host.as_ref()?.sign_in.clone());
    let signed_out = SignIn::SignedOut { problem: None };
    let is_out = |it: &Follower| (sign_in(it)? == signed_out).then_some(());
    owner.until("no sign-in", is_out).await;
    let channel = json!({ "channel": HOST });
    let begun = owner.client.request::<Value>(extension::SIGN_IN, &channel);
    begun.await.unwrap();
    let is_in = |it: &Follower| matches!(sign_in(it)?, SignIn::SignedIn { .. }).then_some(());
    owner.until("the sign-in", is_in).await;
    viewer.until("the sign-in", is_in).await;
    assert!(!format!("{:?}", viewer.events).contains("https://"));
    assert!(format!("{:?}", owner.events).contains("https://"));

    let talk = owner.new_session(&pair.server).await;
    viewer.open(&talk, None).await;
    let write = call("write", json!({ "path": "a.txt", "content": "new" }));
    let write = prompt("Write", &[write]);
    owner.prompt(&talk, "a", &write).await.unwrap();
    let question = viewer.question(&talk).await;

    let is_denied = |answer: Result<Value, Failure>| {
        let failure = answer.unwrap_err();
        assert_eq!(failure.code(), Some(PERMISSION_DENIED), "{failure}");
    };
    for method in FORBIDDEN {
        println!("{method}");
        is_denied(viewer.client.request(method, &channel).await);
    }
    let approve = viewer.answer(&talk, &question, true, None).await;
    assert_eq!(approve.unwrap_err().code(), Some(PERMISSION_DENIED));
    let secret = files::uri(&pair.server.project().join("b.txt"));
    std::fs::write(pair.server.project().join("b.txt"), "secret").unwrap();
    let read = json!({ "channel": "ahp-root://", "uri": secret });
    is_denied(viewer.client.request("resourceRead", &read).await);
    owner
        .client
        .request::<Value>("resourceRead", &read)
        .await
        .unwrap();
    let panel = Panel {
        extension: "todo",
        panel: "list",
        session: talk.session.trim_start_matches("ahp-session:/"),
    };
    for channel in [DEVICES, &panel.uri()] {
        let refused = viewer.client.subscribe(channel, None).await;
        assert_eq!(refused.unwrap_err().code(), Some(PERMISSION_DENIED));
    }
    // Which extensions there are is no secret.
    viewer.client.subscribe(EXTENSIONS, None).await.unwrap();
    let list = |it: &Follower| it.mirror.extensions.clone();
    assert_eq!(viewer.until("the extensions", list).await.extensions, []);

    // The same without an answer, the way other clients of AHP do it.
    let mut raw = Raw::over(pair.knock().await);
    raw.hello(&[&talk.chat]).await;
    let action = json!(turn_started("b", "Do something"));
    let params = json!({ "channel": talk.chat, "clientSeq": 1, "action": action });
    raw.notify("dispatchAction", params).await;
    let is_answer = |message: &Value| message["params"]["rejectionReason"].is_string();
    raw.until("a rejection", is_answer).await;

    assert_eq!(owner.list().await.len(), 1);
    assert_eq!(viewer.list().await.len(), 1);
    owner.answer(&talk, &question, true, None).await.unwrap();
    let turn = viewer.end_of(&talk, "a").await;
    assert!(is_complete(&turn));
    assert_eq!(viewer.chat(&talk).turns.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_device_is_out_at_once() {
    let pair = Pair::new().await;
    let mut lost = pair.client().await;
    // Its owner has another one.
    let phone = Rig::new();
    let id = pair::introduce(&pair.server, &pair.line.address, &phone, Rights::Full).await;
    assert_eq!(id, pair.way.device);
    let talk = lost.new_session(&pair.server).await;
    let slowly = Step {
        pieces: 200,
        pause: 20,
        ..say(&"words ".repeat(400))
    };
    lost.prompt(&talk, "a", &prompt("Talk", &[slowly]))
        .await
        .unwrap();
    lost.until("the reply", |it| it.chat(&talk).active_turn.clone())
        .await;

    // It follows the list of devices, and it has a code that it could give to anybody.
    lost.client.subscribe(DEVICES, None).await.unwrap();
    let code = StartPairing {
        channel: DEVICES.into(),
        rights: Rights::Full,
    };
    let code: PairingCode = lost.client.request(PAIR, code).await.unwrap();

    let laptop = pair.laptop_id();
    let limit = [
        "--on",
        "server",
        "devices",
        "rights",
        laptop.as_str(),
        "view-only",
    ];
    fine(&mut phone.sepulkit(&limit));
    let is_limited = |it: &Follower| match it.events.last()? {
        Event::Connected { .. } => None,
        _ => it.events.iter().rev().find_map(|event| match event {
            Event::Connected { host, .. } => (host.rights == Rights::ViewOnly).then_some(()),
            _ => None,
        }),
    };
    lost.until("fewer rights", is_limited).await;
    assert!(lost.prompt(&talk, "b", "More").await.is_err());
    // Whatever changes in the list from now on is none of its business.
    let is_gone = |event: &Event| matches!(event, Event::Gone(channel) if channel == DEVICES);
    let is_gone = |it: &Follower| it.events.iter().any(is_gone).then_some(());
    lost.until("no list any more", is_gone).await;
    assert_eq!(lost.mirror.devices, None);
    let stranger = Rig::new();
    let addresses = [pair.line.address.clone()];
    let code = code.code.parse().unwrap();
    let paired = pairing::pair(&stranger.place.folder, &addresses, &code, "stranger").await;
    assert!(paired.is_err());
    lost.list().await;
    let seen = format!("{:?}", lost.events);
    let devices = seen.rfind(DEVICES).unwrap();
    assert!(seen[..devices].ends_with("Gone(\""), "it's the last word");

    let revoke = ["--on", "server", "devices", "revoke", laptop.as_str()];
    fine(&mut phone.sepulkit(&revoke));
    let start = Instant::now();
    let is_out = |it: &Follower| match it.events.last()? {
        // Before that, it may have heard that the other device hasn't saved it yet.
        Event::NoHost(problem) => (problem == NOT_WELCOME).then_some(()),
        _ => None,
    };
    lost.until("the end", is_out).await;
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    let list = fine(&mut phone.sepulkit(&["--on", "server", "list"]));
    assert_eq!(list.lines().count(), 1, "the other one still works");

    // Whoever locks itself out hears about it, too.
    let phone_id = DeviceKey::load(&phone.place.folder).unwrap().public().id();
    fine(&mut phone.sepulkit(&["--on", "server", "devices", "revoke", phone_id.as_str()]));
    assert_eq!(
        run(&mut phone.sepulkit(&["--on", "server", "list"])).code,
        1
    );
}

/// A screenshot can have several megabytes, and a phone shows a tenth of its pixels.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_gets_images_in_its_size() {
    let pair = Pair::with_rights(Rights::ViewOnly).await;
    let mut owner = pair.server.client().await;
    let talk = owner.new_session(&pair.server).await;
    let large = drawn(3_000, 2_000);
    std::fs::write(pair.server.project().join("page.png"), &large).unwrap();
    let answer = say("![The page](page.png)\n\n![Nothing](nothing.png)");
    let turn = owner.ask(&talk, &prompt("Show it", &[answer])).await;
    let images = turn.response_parts.iter().filter_map(|part| match part {
        ResponsePart::ContentRef(image) => Some(image.uri.clone()),
        _ => None,
    });
    let images: Vec<String> = images.collect();
    let [page, nothing] = &images[..] else {
        panic!("{images:?}");
    };

    let phone = pair.client().await;
    let read = |uri: &str, width: u32, height: u32| {
        let params = ReadImage {
            channel: talk.chat.clone(),
            uri: uri.to_owned(),
            width,
            height,
        };
        phone
            .client
            .request::<SmallerImage>(extension::READ_IMAGE, params)
    };
    let size = ImageExtra {
        width: 3_000,
        height: 2_000,
    };
    let content = |image: &SmallerImage| BASE64_STANDARD.decode(&image.data).unwrap();
    let small = read(page, 300, 300).await.unwrap();
    assert_eq!((&*small.content_type, small.size), ("image/jpeg", size));
    let decoded = image::load_from_memory(&content(&small)).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (300, 200));
    let whole = read(page, 3_000, 2_000).await.unwrap();
    assert_eq!((&*whole.content_type, whole.size), ("image/png", size));
    assert_eq!(content(&whole), large);

    let missing = read(nothing, 300, 300).await.unwrap_err();
    assert_eq!(missing.to_string(), "Sepulkit didn't find this image.");
    for other in ["file:///etc/passwd", "https://example.com/a.png", ""] {
        let refused = read(other, 300, 300).await.unwrap_err();
        assert_eq!(refused.code(), Some(INVALID_PARAMS), "{other}");
    }
}

/// Each of these requests takes half a minute, because the image may still be imported. Together,
/// they could keep the whole host busy.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_cant_keep_the_host_too_busy_to_lock_it_out() {
    let copilot = Copilot::new();
    let server = Rig::with_copilot(copilot.home());
    let line = pair::only_way_to(&server, json!({ ONLY_WHEN_OPENED: false })).await;
    new_log(&copilot, &server, 1).prompt("Hi");
    server.start_host();
    let pair = Pair::between(server, line, Rights::ViewOnly).await;
    assert_eq!(fine(&mut pair.sepulkit(&["list"])).lines().count(), 1);

    let mut raw = Raw::over(pair.knock().await);
    raw.hello(&[]).await;
    let image = format!("x-sepulkit-content:/blob/{}", "0".repeat(64));
    let read = json!({ "channel": "ahp-root://", "uri": image });
    let read = json!({ "jsonrpc": "2.0", "id": 7, "method": "resourceRead", "params": read });
    let flood = tokio::spawn(async move {
        for _ in 0..3_000 {
            raw.send(&read.to_string()).await;
        }
        raw
    });
    sleep(Duration::from_millis(500)).await;
    let start = Instant::now();
    let laptop = pair.laptop_id();
    fine(
        &mut pair
            .server
            .sepulkit(&["devices", "revoke", laptop.as_str()]),
    );
    let took = start.elapsed();
    println!("locked out after {took:?}");
    assert!(took < Duration::from_secs(10), "{took:?}");
    flood.abort();
}

/// One message can name thousands of channels that don't exist.
#[tokio::test(flavor = "multi_thread")]
async fn made_up_channels_dont_keep_the_host_busy_either() {
    let pair = Arc::new(Pair::with_rights(Rights::ViewOnly).await);
    let new = |number: usize| match number % 3 {
        0 => format!("ahp-session:/ROUND-{number}"),
        _ => format!("ahp-chat:/a/x-sepulkit-branch/ROUND-0000-7000-8000-{number:012}"),
    };
    let channels: Vec<String> = (0..14_000).map(new).collect();
    let params = json!({
        "channel": "ahp-root://",
        "protocolVersions": ["1.1.0"],
        "clientId": "flood",
        "initialSubscriptions": channels,
    });
    let hello = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": params });
    let hello = Arc::new(hello.to_string());
    let rounds = Arc::<AtomicU32>::default();
    let mut floods = JoinSet::new();
    for _ in 0..6 {
        let (pair, hello, rounds) = (pair.clone(), hello.clone(), rounds.clone());
        floods.spawn(async move {
            loop {
                let round = rounds.fetch_add(1, Ordering::Relaxed);
                let mut raw = Raw::over(pair.knock().await);
                let hello = hello.replace("ROUND", &format!("{round:08x}"));
                raw.send(&hello).await;
                let Some(answer) = raw.next().await else {
                    return;
                };
                assert_eq!(answer["result"]["snapshots"], json!([]), "{answer}");
            }
        });
    }
    sleep(Duration::from_secs(3)).await;
    let start = Instant::now();
    let laptop = pair.laptop_id();
    fine(
        &mut pair
            .server
            .sepulkit(&["devices", "revoke", laptop.as_str()]),
    );
    let took = start.elapsed();
    let rounds = rounds.load(Ordering::Relaxed);
    println!("locked out after {took:?} and {rounds} messages");
    assert!(took < Duration::from_secs(10), "{took:?}");
}

/// The answer has got lost, so the request comes again. By then, somebody has changed it back.
#[tokio::test(flavor = "multi_thread")]
async fn a_repeated_request_undoes_nothing() {
    let pair = Pair::with_rights(Rights::ViewOnly).await;
    let laptop = pair.laptop_id();
    let rights = || {
        let list = as_json(&mut pair.server.sepulkit(&["devices"]));
        list["canConnect"]["devices"][0]["rights"].clone()
    };
    let widen = json!({ "channel": DEVICES, "device": laptop, "rights": "full" });
    let mut first = Raw::connect(&pair.server).await;
    first.hello(&[]).await;
    let answer = first.request(CHANGE_DEVICE, widen.clone()).await;
    assert!(answer["error"].is_null(), "{answer}");
    assert_eq!(rights(), "full");
    let limit = ["devices", "rights", laptop.as_str(), "view-only"];
    fine(&mut pair.server.sepulkit(&limit));

    let mut again = Raw::connect(&pair.server).await;
    again.name.clone_from(&first.name);
    again.hello(&[]).await;
    let answer = again.request(CHANGE_DEVICE, widen.clone()).await;
    assert!(answer["error"].is_null(), "{answer}");
    assert_eq!(rights(), "viewOnly");

    // If the user really wants it once more, that's another request.
    again.request(CHANGE_DEVICE, widen).await;
    assert_eq!(rights(), "full");
}

/// The host dies while a device locks itself out. Whatever `sepulkit` says then has to be true.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_hears_that_theyre_out_if_they_arent() {
    let pair = Pair::new().await;
    let laptop = pair.laptop_id();
    // The host waits for this one, so it's always there to say no to the other one.
    pair::introduce(&pair.server, &pair.line.address, &Rig::new(), Rights::Full).await;
    for round in 0..5 {
        let revoking = start(&mut pair.sepulkit(&["devices", "revoke", laptop.as_str()]));
        sleep(Duration::from_millis(70 * round)).await;
        pair.server.kill_host();
        pair.server.start_host();
        let done = end(revoking);
        let list = fine(&mut pair.server.sepulkit(&["devices", "--json"]));
        let is_out = !list.contains(laptop.as_str());
        println!("round {round}: {}, out: {is_out}", done.code);
        assert_eq!(done.code == 0, is_out, "{done:?}");
        if is_out {
            pair::introduce(&pair.server, &pair.line.address, &pair.laptop, Rights::Full).await;
        }
    }
}

/// A server with a host, and a client on another device that writes its messages by hand. There's
/// nothing between the two that would be faster than the client.
async fn direct_connection(rights: Rights) -> (Rig, Raw) {
    let (server, laptop) = (Rig::new(), Rig::new());
    let address = pair::direct_way_to(&server);
    server.start_host();
    let id = pair::introduce(&server, &address, &laptop, rights).await;
    let folder = &laptop.place.folder;
    let me = DeviceKey::load(folder).unwrap();
    let them = Known::new(folder).get(&id).unwrap().unwrap().key;
    let mut client = Raw::over(knock(&address, &me, them).await.unwrap());
    client.hello(&[]).await;
    (server, client)
}

/// The host closes the connection while the rest of the message is still on its way. Whoever writes
/// such a client has to find out what's wrong with it.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_says_too_much_learns_why_the_connection_ends() {
    let (_server, mut client) = direct_connection(Rights::ViewOnly).await;
    client.send(&"x".repeat(2 * 1024 * 1024)).await;
    sleep(Duration::from_millis(200)).await;
    let refused = client.next().await.expect("no reason");
    let reason = "This message is too long. The limit is 1 MB.";
    assert_eq!(refused["error"]["message"], reason);
}

/// Clients say something all the time, for example that they're still there. If that arrives when the
/// host has ended, Windows throws away what the client hasn't read yet.
#[tokio::test(flavor = "multi_thread")]
async fn the_last_answer_of_a_host_arrives() {
    let (server, mut client) = direct_connection(Rights::Full).await;
    let params = json!({ "channel": HOST });
    let stop =
        json!({ "jsonrpc": "2.0", "id": "last", "method": extension::STOP_HOST, "params": params });
    client.send(&stop.to_string()).await;
    // This computer is busy.
    sleep(Duration::from_millis(200)).await;
    client.notify(extension::LISTENING, json!({})).await;
    sleep(Duration::from_millis(200)).await;
    let answer = client.until("the answer", |it| it["id"] == "last").await;
    assert!(answer["error"].is_null(), "{answer}");

    // The client never closes the connection, and that doesn't keep the host.
    assert_eq!(server.wait_for_end(), Some(0));
}

/// It gets lost all the same, for example with the connection, and there's no other host that could
/// give it once more.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_waits_for_the_answer_of_a_host_that_has_ended() {
    let pair = Pair::new().await;
    // So there's time to cut it before the answer has arrived.
    let slow = Weather::Slow(Duration::from_millis(400), 10_000_000);
    pair.line.set(slow);
    let stopping = start(&mut pair.sepulkit(&["stop-host"]));
    let log = || pair.server.log();
    let has_heard = async || {
        log()
            .contains("a client wants the host to end")
            .then_some(())
    };
    eventually("the wish", has_heard).await;
    pair.line.cut();
    let start = Instant::now();
    let done = end(stopping);
    assert_eq!(done.code, 0, "{done:?}");
    assert!(done.err.ends_with("The host has ended.\n"), "{done:?}");
    assert!(start.elapsed() < Duration::from_secs(30), "{done:?}");
}

/// A device that's gone may have let others in, and they're still there.
#[tokio::test(flavor = "multi_thread")]
async fn the_guests_of_a_lost_device_are_named() {
    let pair = Pair::new().await;
    let code = as_json(&mut pair.sepulkit(&["pair"]));
    let open = run(&mut pair.server.sepulkit(&["devices"]));
    assert!(open.err.contains("gets full control"), "{open:?}");
    let guest = Rig::new();
    let addresses = [pair.line.address.clone()];
    let code = code["code"].as_str().unwrap().parse().unwrap();
    let paired = pairing::pair(&guest.place.folder, &addresses, &code, "guest").await;
    let device = paired.unwrap().id();
    let listed = fine(&mut pair.server.sepulkit(&["devices"]));
    assert!(listed.contains(", let in now by laptop"), "{listed}");

    // The guest lets itself in once more, so that nobody sees who that was.
    let way = Way {
        folder: guest.place.folder.clone(),
        device,
    };
    let there = Follower::connect(options(Target::There(way))).await;
    let params = json!({ "channel": DEVICES, "rights": "full" });
    let code: Value = there.client.request(PAIR, params).await.unwrap();
    let code = code["code"].as_str().unwrap().parse().unwrap();
    let paired = pairing::pair(&guest.place.folder, &addresses, &code, "printer").await;
    paired.unwrap();
    let revoked = run(&mut pair.server.sepulkit(&["devices", "revoke", "laptop"]));
    assert_eq!(revoked.code, 0, "{revoked:?}");
    assert!(revoked.err.contains("  printer "), "{revoked:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn strangers_and_web_pages_get_nothing() {
    let pair = Pair::new().await;
    let port = pair::settings_of(&pair.server)["network_port"].as_u64();
    let port = u16::try_from(port.unwrap()).unwrap();
    // What a browser would send for a page that somebody has made for this. The number that it
    // makes up is 16 zeros here, in Base64: a real one looks like a secret to the scan in the CI.
    let number = format!("{}==", "A".repeat(22));
    let page = format!(
        "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://example.com\r\n\
         Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: {number}\r\n\r\n"
    );
    let hello = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;
    for bytes in [page.as_str(), hello] {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.write_all(bytes.as_bytes()).unwrap();
        let mut answer = Vec::new();
        // On some systems, the end of the connection is an error.
        let _ = stream.read_to_end(&mut answer);
        assert!(answer.len() <= 7, "only an alert of TLS: {answer:?}");
    }

    // Somebody who knows everything but has no key of their own that counts.
    let stranger = Rig::new();
    let known = Known::new(&pair.laptop.place.folder).list().unwrap();
    Known::new(&stranger.place.folder)
        .add(known[0].clone())
        .unwrap();
    let refused = run(&mut stranger.sepulkit(&["--on", "server", "list"]));
    assert_eq!(refused.code, 1);
    assert!(
        refused.err.contains("doesn't let this one in"),
        "{refused:?}"
    );
    // And somebody who pretends to be the server.
    let me = DeviceKey::load(&pair.laptop.place.folder).unwrap();
    let other = DeviceKey::load(&stranger.place.folder).unwrap().public();
    let other = knock(&pair.line.address, &me, other).await;
    assert!(other.is_err());
    fine(&mut pair.sepulkit(&["list"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_on_a_terrible_line_arrives_once() {
    let pair = Pair::new().await;
    let mut client = pair.client().await;
    let talk = client.new_session(&pair.server).await;
    let mut sent = Vec::new();
    for number in 0..40 {
        let id = format!("p{number}");
        // Some of them take a while until they're through.
        let text = format!("{}{}", prompt(&id, &[say(&id)]), " ".repeat(number * 3_000));
        let action = turn_started(&id, &text);
        let (sender, chat) = (client.client.clone(), talk.chat.clone());
        sent.push(tokio::spawn(async move {
            sender.dispatch(&chat, &action).await
        }));
        match number % 8 {
            0 => pair.line.cut(),
            2 => pair
                .line
                .set(Weather::Slow(Duration::from_millis(30), 400_000)),
            3 => pair.line.garble(),
            4 => pair.line.forget(),
            5 => pair.line.set(Weather::Gone),
            6 => pair.line.set(Weather::Fine),
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    for answer in sent {
        answer.await.unwrap().unwrap();
    }
    client
        .until("the end of all", |it| {
            (it.chat(&talk).turns.len() == 40).then_some(())
        })
        .await;
    let mut turns: Vec<_> = client.chat(&talk).turns.iter().map(text).collect();
    turns.sort_by_key(|text| text[1..].parse::<u32>().unwrap());
    let expected: Vec<_> = (0..40).map(|number| format!("p{number}")).collect();
    assert_eq!(turns, expected);
    assert_eq!(pair.server.requests().len(), 40);

    // Another device gets a page at a time, even if it doesn't say how much it wants.
    let mut other = pair.client().await;
    other.open(&talk, None).await;
    let chat = other.chat(&talk);
    assert!((1..=20).contains(&chat.turns.len()));
    assert!(chat.turns_next_cursor.is_some());
}

/// The user takes back a prompt while the other device isn't there.
#[tokio::test(flavor = "multi_thread")]
async fn what_nobody_waits_for_isnt_sent() {
    let pair = Pair::new().await;
    let mut client = pair.client().await;
    let talk = client.new_session(&pair.server).await;
    let moment = Duration::from_millis(200);

    // Nobody knows yet that this connection is dead, so it's sent, but doesn't arrive.
    pair.line.forget();
    let never = client.prompt(&talk, "never-1", "Never mind");
    assert!(timeout(moment, never).await.is_err());
    client.ask(&talk, "One").await;

    // This one waits for the connection.
    pair.line.set(Weather::Gone);
    let is_away = |client: &Follower| {
        let last = client.events.last();
        matches!(last, Some(Event::Lost { .. } | Event::NoHost(_))).then_some(())
    };
    client.until("no connection", is_away).await;
    let never = client.prompt(&talk, "never-2", "Never mind that either");
    assert!(timeout(moment, never).await.is_err());
    pair.line.set(Weather::Fine);
    client.ask(&talk, "Two").await;

    let turns = client.chat(&talk).turns.iter();
    let asked: Vec<&str> = turns.map(|turn| &*turn.message.text).collect();
    assert_eq!(asked, ["One", "Two"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_connection_is_replaced_at_once() {
    let pair = Pair::new().await;
    let mut client = pair.client().await;
    let talk = client.new_session(&pair.server).await;
    // Answers that an outage has held up mustn't make the client more patient.
    for _ in 0..2 {
        pair.line.set(Weather::Gone);
        tokio::time::sleep(Duration::from_secs(4)).await;
        pair.line.set(Weather::Fine);
        client.list().await;
    }
    for number in 0..3 {
        pair.line.forget();
        let start = Instant::now();
        client.list().await;
        // Usually it's three seconds. If the outages counted, it would be eight, and without help, TCP would go on
        // trying for a quarter of an hour.
        let time = start.elapsed();
        assert!(time < Duration::from_secs(6), "{time:?}");
        let turn = client.ask(&talk, &format!("number {number}")).await;
        assert!(is_complete(&turn));
    }
    assert_eq!(pair.server.requests().len(), 3);
}

/// A second connection can be found although the line is only slow. It doesn't work any faster then.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_way_only_takes_longer() {
    let pair = Pair::new().await;
    let mut client = pair.client().await;
    let talk = client.new_session(&pair.server).await;
    // More than three seconds until an answer is there.
    let far = Duration::from_millis(1_600);
    pair.line.set(Weather::Slow(far, 1_000_000));
    for number in 0..5 {
        let turn = client.ask(&talk, &format!("number {number}")).await;
        assert!(is_complete(&turn));
    }
    pair.line.set(Weather::Fine);
    assert!(is_complete(&client.ask(&talk, "Back at home").await));
    assert_eq!(pair.server.requests().len(), 6);
}

/// The user drops a file on a prompt. The agent is somewhere else, and so is the host by the time
/// that all of it has arrived.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_gets_a_file_from_another_device() {
    let pair = Pair::new().await;
    let mut client = pair.client().await;
    let talk = client.new_session(&pair.server).await;
    let content: Vec<u8> = (0..3_000_000_u32).map(|it| (it % 251) as u8).collect();
    let here = pair.laptop.project().join("large.bin");
    std::fs::write(&here, &content).unwrap();
    pair.line
        .set(Weather::Slow(Duration::from_millis(10), 3_000_000));
    let adding = {
        let (client, session) = (client.client.clone(), talk.session.clone());
        let here = here.clone();
        tokio::spawn(async move { client.add_file(&session, &here).await })
    };
    for _ in 0..3 {
        sleep(Duration::from_millis(250)).await;
        pair.line.cut();
        assert!(is_complete(&client.ask(&talk, "Meanwhile").await));
    }
    pair.server.kill_host();
    pair.server.start_host();
    let there = adding.await.unwrap().unwrap();
    let there = files::path(&there).unwrap();
    assert!(there.ends_with("large.bin"), "{there:?}");
    assert_eq!(std::fs::read(&there).unwrap(), content);

    let nothing = pair.laptop.project().join("empty");
    std::fs::write(&nothing, "").unwrap();
    let there = client.client.add_file(&talk.session, &nothing).await;
    let there = files::path(&there.unwrap()).unwrap();
    assert_eq!(std::fs::read(&there).unwrap(), b"");
    let folder = pair.laptop.project();
    for (session, path, problem) in [
        (&*talk.session, &folder, "it isn't a file"),
        ("ahp-session:/nobody", &here, "no such session"),
    ] {
        let refused = client.client.add_file(session, path).await.unwrap_err();
        assert!(refused.contains(problem), "{refused}");
    }
    // It goes away together with the session.
    fine(&mut pair.sepulkit(&["delete", &talk.session]));
    assert!(!there.exists());
}

/// Somebody watches a large output over a bad line. Everyone else mustn't notice.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_device_holds_nobody_up() {
    let pair = Pair::new().await;
    let mut slow = pair.client().await;
    let mut local = pair.server.client().await;
    let talk = local.new_session(&pair.server).await;
    slow.open(&talk, None).await;
    pair.line
        .set(Weather::Slow(Duration::from_millis(100), 20_000));
    // The prompt has all of it as well, and with more, it would be too long for the model.
    let chatty = Step {
        pieces: 2_000,
        ..say(&"many words ".repeat(10_000))
    };
    let start = Instant::now();
    let turn = local.ask(&talk, &prompt("Talk", &[chatty])).await;
    assert!(is_complete(&turn));
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "{:?}",
        start.elapsed()
    );
    // Over there, it takes a while. But it all arrives.
    let is_behind = |it: &Follower| Some(it.chat(&talk).turns.is_empty());
    assert!(slow.until("the chat", is_behind).await);
    pair.line.set(Weather::Fine);
    let seen = slow.end_of(&talk, &turn.id).await;
    assert_eq!(text(&seen), text(&turn));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_was_killed_comes_back_with_its_devices() {
    let pair = Pair::new().await;
    let mut client = pair.client().await;
    let talk = client.new_session(&pair.server).await;
    let slowly = Step {
        pieces: 30,
        pause: 20,
        ..say("The quick brown fox jumps over the lazy dog.")
    };
    client
        .prompt(&talk, "a", &prompt("Talk", &[slowly]))
        .await
        .unwrap();
    client
        .until("the reply", |it| it.chat(&talk).active_turn.clone())
        .await;
    pair.server.kill_host();
    // This one waits on the laptop.
    let action = turn_started("b", "Are you back?");
    let (sender, chat) = (client.client.clone(), talk.chat.clone());
    let waiting = tokio::spawn(async move { sender.dispatch(&chat, &action).await });
    let is_gone = |it: &Follower| matches!(it.events.last()?, Event::NoHost(_)).then_some(());
    client.until("the bad news", is_gone).await;
    assert!(!waiting.is_finished());
    pair.server.start_host();
    assert!(!waiting.await.unwrap().unwrap().already);
    for id in ["a", "b"] {
        assert!(is_complete(&client.end_of(&talk, id).await));
    }
    let is_new = |event: &Event| {
        matches!(
            event,
            Event::Connected {
                restarted: true,
                ..
            }
        )
    };
    assert_eq!(client.events.iter().filter(|it| is_new(it)).count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn files_for_a_prompt_come_from_the_other_device() {
    let pair = Pair::new().await;
    let client = pair.client().await;
    let project = pair.server.project();
    std::fs::create_dir(project.join("src")).unwrap();
    for file in ["src/look.rs", "src/overlook.rs", "readme.md"] {
        std::fs::write(project.join(file), "").unwrap();
    }
    let folder = files::uri(&files::real_path(&project).unwrap());
    let params = json!({ "channel": HOST, "folder": folder, "text": "look", "most": 5 });
    let found = eventually("all files", || async {
        let found = client
            .client
            .request::<Value>(extension::FIND_FILES, &params);
        let found = found.await.unwrap();
        (found["isComplete"] == true).then_some(found)
    });
    let found = found.await;
    let paths: Vec<_> = found["files"].as_array().unwrap().iter().collect();
    let expected = json!([
        { "path": "src/look.rs", "isFolder": false },
        { "path": "src/overlook.rs", "isFolder": false },
    ]);
    assert_eq!(json!(paths), expected);

    let params = json!({ "channel": "ahp-root://", "uri": folder });
    let list = client.client.request::<Value>("resourceList", &params);
    let list = list.await.unwrap();
    assert_eq!(
        list["entries"][0],
        json!({ "name": ".git", "type": "directory" })
    );
}
