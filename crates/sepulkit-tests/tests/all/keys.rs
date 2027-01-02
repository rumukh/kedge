//! Models from companies that know the user by a key: adding one, changing its key, trying and removing it. And four
//! promises about keys. Nobody gets one back from the host. No command takes one. If a tool finds one, nobody sees it.
//! And only the user decides which sources there are.

use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
};

use ahp_types::state::{SessionModelInfo, ToolCallState, TurnState};
use base64::{Engine, prelude::BASE64_STANDARD};
use sepulkit_link::{
    AGENT_MARK, SESSION_MARK,
    client::Failure,
    extension::{BackgroundKind, BackgroundOutput, HOST, ModelSource, NoteExtra, READ_BACKGROUND},
    extensions::{CommandDone, RUN_COMMAND, RunCommand},
    files,
    sources::{
        ADD_SOURCE, FIND_MODELS, FoundModels, REMOVE_SOURCE, SourceOffer, TRY_SOURCE, TriedSource,
    },
};
use sepulkit_tests::{
    REAL_TOOLS,
    script::{self, COMPANIES, Step, call, prompt, say},
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    cli::{self, Done, end, fine, sepulkit, start},
    companies::{Companies, OTHERS},
    extensions,
    rig::{Follower, Rig, calls, eventually, text, wait_until},
    sources::until_cost,
};

pub const KEY: &str = "sk-ant-api03-q7Zr_0mXw4TbN9cLhV2sYdKe8uJfGa1PoRi5-EnBtQxWzCk3MvHy6DlUgIjSAA";
const NEXT_KEY: &str =
    "sk-ant-api03-Lw8Kp_2nRt5VxCz7BmQj4HgFd9SaYe3UiOo6-TyNrMkEbWqDlXhGv1JcZuPfIsAA";
const ROUTER_KEY: &str = "sk-or-v1-5f0d93c1a7e24b86d8f31c09e5b7a2466cd1f08e3a9b7452";

/// What stands for a key where there was one.
pub const HIDDEN: &str = "<key hidden by Sepulkit>";

const OPUS: &str = "anthropic/claude-opus-5.6";

fn start_with(companies: &Companies, more: &[(&str, &str)]) -> Rig {
    let rig = Rig::new();
    go_on_with(&rig, companies, more);
    rig
}

fn go_on_with(rig: &Rig, companies: &Companies, more: &[(&str, &str)]) {
    rig.start_host_with(&[&[(COMPANIES, companies.address.as_str())], more].concat());
}

/// Runs a command that reads a key.
fn enter(rig: &Rig, arguments: &[&str], key: &str) -> Done {
    let mut command = start(rig.sepulkit(arguments).stdin(Stdio::piped()));
    let mut input = command.stdin.take().unwrap();
    // It may not want it.
    let _ = input.write_all(format!("{key}\n").as_bytes());
    drop(input);
    end(command)
}

pub fn add(rig: &Rig, source: &str, key: &str) -> Done {
    let done = enter(rig, &["source", "add", source], key);
    assert_eq!(done.code, 0, "{done:?}");
    done
}

/// One that knows everything about the host.
async fn client_of(rig: &Rig) -> Follower {
    let mut client = rig.client().await;
    let is_here = |it: &Follower| {
        let models = &it.mirror.root.as_ref()?.agents.first()?.models;
        (it.mirror.host.is_some() && !models.is_empty()).then_some(())
    };
    client.until("the state of the host", is_here).await;
    client
}

fn sources(client: &Follower) -> &[ModelSource] {
    client
        .mirror
        .host
        .as_ref()
        .map_or(&[], |host| &host.sources)
}

fn models(client: &Follower) -> Vec<&str> {
    let agents = client.mirror.root.as_ref().map(|root| &root.agents);
    let models = agents.and_then(|it| it.first()).map(|it| &it.models);
    models
        .into_iter()
        .flatten()
        .map(|it| it.id.as_str())
        .collect()
}

/// Something that no key has apart from these.
fn parts_of(key: &str) -> Vec<String> {
    let encoded = BASE64_STANDARD.encode(key);
    let parts = [key, &encoded].map(|text| {
        let text = text.trim_end_matches('=').as_bytes().windows(16);
        text.map(|part| String::from_utf8(part.to_vec()).unwrap())
            .collect::<Vec<_>>()
    });
    parts.concat()
}

#[track_caller]
pub fn assert_has_no_key(what: &str, text: &str) {
    for key in [KEY, NEXT_KEY, ROUTER_KEY] {
        let found = parts_of(key).into_iter().find_map(|part| text.find(&part));
        if let Some(at) = found {
            let start = text.floor_char_boundary(at.saturating_sub(300));
            let before: String = text[start..at]
                .chars()
                .filter(|it| !it.is_control())
                .collect();
            panic!("{what} has a part of a key, behind this: {before}");
        }
    }
}

/// Every file in there, except for the one that's made for keys.
#[track_caller]
pub fn assert_no_file_has_a_key(folder: &Path) {
    let mut open = vec![folder.to_owned()];
    let mut count = 0;
    while let Some(path) = open.pop() {
        if path.is_dir() {
            open.extend(fs::read_dir(path).unwrap().map(|it| it.unwrap().path()));
        } else if !path.ends_with("source-keys.json") {
            // Somebody may have it only for themselves, or it's gone by now.
            let Ok(content) = fs::read(&path) else {
                continue;
            };
            assert_has_no_key(
                &path.display().to_string(),
                &String::from_utf8_lossy(&content),
            );
            count += 1;
        }
    }
    assert!(count > 3, "only {count} files");
}

fn key_file(rig: &Rig) -> PathBuf {
    rig.place.folder.join("source-keys.json")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_company_is_added_used_and_removed() {
    let companies = Companies::new(&[KEY, NEXT_KEY]);
    let rig = start_with(&companies, &[]);
    let mut client = client_of(&rig).await;
    let talk = client.new_session(&rig).await;
    client
        .ask(&talk, &prompt("Hi", &[say("hi from Copilot")]))
        .await;
    let list = fine(&rig, &["source"]);
    assert!(
        list.starts_with("GitHub Copilot: 2 models. You aren't signed in."),
        "{list}"
    );
    assert!(
        list.contains("`sepulkit source add anthropic` adds Anthropic: Claude."),
        "{list}"
    );

    // A wrong key changes nothing.
    let wrong = enter(&rig, &["source", "add", "anthropic"], "sk-ant-api03-wrong");
    assert_eq!(wrong.code, 1, "{wrong:?}");
    assert!(wrong.err.contains("Anthropic doesn't accept"), "{wrong:?}");
    // One for somebody else doesn't even get there.
    let asked = companies.asked().len();
    let other = enter(&rig, &["source", "add", "anthropic"], ROUTER_KEY);
    assert!(
        other
            .err
            .contains("This is a key for OpenRouter, not for Anthropic."),
        "{other:?}"
    );
    assert_eq!(companies.asked().len(), asked);
    let nothing = enter(&rig, &["source", "add", "anthropic"], "");
    assert!(
        nothing.err.contains("There's nothing to save."),
        "{nothing:?}"
    );
    let unknown = enter(&rig, &["source", "add", "mistral"], KEY);
    assert!(
        unknown
            .err
            .contains("There's no source \"mistral\". It can be anthropic or openrouter."),
        "{unknown:?}"
    );
    assert!(!key_file(&rig).exists() && sources(&client).is_empty());

    let added = add(&rig, "Anthropic", KEY);
    let (first, second) = added.out.split_once('\n').unwrap();
    assert_eq!(first, "Anthropic is added, with 2 models.");
    let works =
        "It works: Claude Haiku 5.5 has called a tool and understood what came back. That took ";
    assert!(
        second.starts_with(works) && second.contains(" s and cost less than $0.01."),
        "{second}"
    );
    let is_there = |it: &Follower| sources(it).first().cloned();
    let source = client.until("the source", is_there).await;
    assert_eq!(
        (&*source.id, source.models, &source.problem),
        ("anthropic", 2, &None)
    );
    let expected = [
        "scripted-large",
        "scripted-small",
        OPUS,
        "anthropic/claude-haiku-5.5",
    ];
    let has_models = |it: &Follower| (models(it) == expected).then_some(());
    client.until("its models", has_models).await;
    let shown = fine(&rig, &["models"]);
    let titles: Vec<_> = shown
        .lines()
        .filter(|line| !line.starts_with([' ', '*']))
        .collect();
    assert_eq!(titles, ["GitHub Copilot", "Anthropic"], "{shown}");

    // The conversation goes there and comes back.
    fine(&rig, &["model", "anthropic/opus", "--session", talk.name()]);
    let turn = client
        .ask(&talk, &prompt("Hi", &[say("hi from Anthropic")]))
        .await;
    assert_eq!(text(&turn), "hi from Anthropic");
    until_cost(&mut client, &talk, "about 0.02 credits and less than $0.01").await;
    let request = companies.asked().pop().unwrap();
    assert_eq!(
        (&*request.what, request.key.as_deref()),
        ("POST /v1/messages", Some(KEY))
    );
    assert!(request.rest.contains("hi from Copilot"), "{}", request.rest);
    client
        .use_model(&talk.chat, json!({ "id": "scripted-small" }))
        .await
        .unwrap();
    let turn = client.ask(&talk, &prompt("Hi", &[say("hi again")])).await;
    assert_eq!(text(&turn), "hi again");

    // Another key takes the place of the old one.
    let changed = add(&rig, "anthropic", NEXT_KEY);
    assert!(
        changed
            .out
            .starts_with("Anthropic has its new key, with 2 models.\n"),
        "{changed:?}"
    );
    companies.refuse(KEY);
    let tested = fine(&rig, &["source", "test"]);
    assert!(tested.starts_with(works), "{tested}");
    assert_eq!(
        companies.asked().pop().unwrap().key.as_deref(),
        Some(NEXT_KEY)
    );

    // The next host has it as well.
    rig.kill_host();
    go_on_with(&rig, &companies, &[]);
    let mut client = client_of(&rig).await;
    client.open(&talk, None).await;
    client
        .use_model(&talk.chat, json!({ "id": OPUS }))
        .await
        .unwrap();
    let turn = client
        .ask(&talk, &prompt("Hi", &[say("hi once more")]))
        .await;
    assert_eq!(text(&turn), "hi once more");
    assert_eq!(
        companies.asked().pop().unwrap().key.as_deref(),
        Some(NEXT_KEY)
    );
    assert_no_file_has_a_key(&rig.place.folder);

    let removed = sepulkit(&rig, &["source", "remove", "anthropic"]);
    assert_eq!(
        removed.out,
        "Anthropic is removed, and its key is deleted here.\n"
    );
    assert!(
        removed.err.contains("until you delete it there: https://"),
        "{removed:?}"
    );
    let is_gone = |it: &Follower| (sources(it).is_empty() && models(it).len() == 2).then_some(());
    client.until("its end", is_gone).await;
    assert_eq!(fs::read_to_string(key_file(&rig)).unwrap(), "{}");
    let needs_another = |it: &Follower| it.extra(&talk).model_missing.then_some(());
    client.until("the missing model", needs_another).await;
    let asked = companies.asked().len();
    let refused = client.prompt(&talk, "late", "Hi").await.unwrap_err();
    let expected = format!(
        "The model of this session, \"{OPUS}\", doesn't exist any more. Choose another one first."
    );
    assert_eq!(refused.to_string(), expected);
    assert_eq!(companies.asked().len(), asked);
    let again = sepulkit(&rig, &["source", "remove", "anthropic"]);
    assert!(
        again.err.contains("There's no source \"anthropic\"."),
        "{again:?}"
    );
}

/// Some keys look right, and can't work here. The user hears what to do, before they enter one and after that.
#[test]
fn a_key_that_cannot_work_here_says_why() {
    let companies = Companies::new(&[KEY]);
    companies.ask_for_workspace(KEY);
    let rig = start_with(&companies, &[]);
    let offers = cli::json(&rig, &["source"])["offers"].clone();
    let advice = offers[0]["keys"]["advice"].as_str().unwrap();
    assert!(
        advice.starts_with("Under \"Scope\", choose one workspace"),
        "{advice}"
    );

    let refused = |key: &str| {
        let done = enter(&rig, &["source", "add", "anthropic"], key);
        assert_eq!((done.code, &*done.out), (1, ""), "{done:?}");
        done.err
    };
    let said = refused(KEY);
    let expected = "This key is for a whole organization at Anthropic, and Sepulkit needs one for a single workspace. \
                    Make a new one at https://platform.claude.com/keys/api-keys, and choose the workspace under \"Scope\".";
    assert!(said.contains(expected), "{said}");
    // These don't even get there. They could do more than a key for models, or nobody else may have them.
    let asked = companies.asked().len();
    for (key, expected) in [
        ("sk-ant-admin01-madeup", "This is an Admin API key."),
        (
            "sk-ant-oat01-madeup",
            "This is the sign-in of a Claude subscription.",
        ),
    ] {
        let said = refused(key);
        assert!(said.contains(expected), "{said}");
    }
    assert_eq!(companies.asked().len(), asked);
    assert!(!key_file(&rig).exists());
}

/// Nobody would see it, so nobody could remove it.
#[tokio::test(flavor = "multi_thread")]
async fn no_key_stays_without_its_source() {
    let companies = Companies::new(&[KEY, NEXT_KEY]);
    companies.limit(NEXT_KEY);
    let rig = start_with(&companies, &[]);
    let saved = || {
        let saved = fs::read(key_file(&rig)).unwrap();
        serde_json::from_slice::<BTreeMap<String, Value>>(&saved).unwrap()
    };
    let memory = rig.place.folder.join("host.json");
    // That's where it would be written to first.
    let obstacle = memory.with_extension("new");
    let fails = |key: &str| {
        // The host may just be writing there.
        wait_until("a free place", || fs::create_dir(&obstacle).is_ok());
        let done = enter(&rig, &["source", "add", "anthropic"], key);
        assert_eq!((done.code, &*done.out), (1, ""), "{done:?}");
        fs::remove_dir(&obstacle).unwrap();
    };
    fails(KEY);
    assert_eq!(saved(), BTreeMap::new());

    // The one from before is still there.
    add(&rig, "anthropic", KEY);
    let before = saved();
    fails(NEXT_KEY);
    rig.kill_host();
    go_on_with(&rig, &companies, &[]);
    fine(&rig, &["source", "test"]);
    assert_eq!(companies.asked().pop().unwrap().key.as_deref(), Some(KEY));

    // Its host has died in between. And there's one that only a newer version knows.
    rig.kill_host();
    let mut remembered: Value = serde_json::from_slice(&fs::read(&memory).unwrap()).unwrap();
    let later = json!([{ "id": "later", "address": "somewhere" }]);
    remembered["added_sources"] = later.clone();
    fs::write(&memory, remembered.to_string()).unwrap();
    let mut keys = before.clone();
    keys.insert("later".into(), before["anthropic"].clone());
    fs::write(key_file(&rig), json!(keys).to_string()).unwrap();
    go_on_with(&rig, &companies, &[]);
    assert_eq!(saved().into_keys().collect::<Vec<_>>(), ["later"]);
    let client = client_of(&rig).await;
    assert!(sources(&client).is_empty());
    add(&rig, "anthropic", KEY);
    assert_eq!(
        saved().into_keys().collect::<Vec<_>>(),
        ["anthropic", "later"]
    );
    let remembered: Value = serde_json::from_slice(&fs::read(&memory).unwrap()).unwrap();
    assert_eq!(
        remembered["added_sources"],
        json!([later[0], { "id": "anthropic" }])
    );
}

/// Whoever has lost a key gets a new one where it's from, but not here.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_gets_a_key_back() {
    let companies = Companies::new(&[KEY]);
    let rig = start_with(&companies, &[]);
    let client = client_of(&rig).await;
    let asks = client.client.clone();
    let mut all = Vec::new();
    let mut ask = async |what: &str, more: Value| {
        let mut params = json!({ "channel": HOST });
        params
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let answer = asks.request::<Value>(what, params).await;
        let said = match &answer {
            Ok(answer) => answer.to_string(),
            Err(problem) => format!("{problem} {problem:?}"),
        };
        assert_has_no_key(what, &said);
        all.push(said);
        answer
    };
    let wrong = json!({ "source": "openrouter", "key": KEY });
    ask(ADD_SOURCE, wrong).await.unwrap_err();
    for broken in [
        json!({ "key": [KEY] }),
        json!({ "source": KEY }),
        json!({ "source": [KEY], "key": KEY }),
    ] {
        ask(ADD_SOURCE, broken).await.unwrap_err();
    }
    ask(ADD_SOURCE, json!({ "source": KEY, "key": KEY }))
        .await
        .unwrap_err();
    let added = ask(ADD_SOURCE, json!({ "source": "anthropic", "key": KEY }))
        .await
        .unwrap();
    assert_eq!(added["id"], "anthropic");
    let tried = ask(TRY_SOURCE, json!({ "source": "anthropic" }))
        .await
        .unwrap();
    let tried: TriedSource = serde_json::from_value(tried).unwrap();
    assert_eq!(tried.model, "Claude Haiku 5.5");
    ask(FIND_MODELS, json!({ "text": "", "most": 100 }))
        .await
        .unwrap();

    // Somebody can look at files on this computer, but not at Sepulkit's own.
    let file = files::uri(&key_file(&rig));
    assert!(fs::metadata(key_file(&rig)).is_ok());
    for what in ["resourceRead", "resourceResolve"] {
        let params = json!({ "channel": "ahp-root://", "uri": file });
        let answer = client.client.request::<Value>(what, params).await;
        assert_has_no_key(what, &format!("{answer:?}"));
        if what == "resourceRead" {
            assert!(matches!(answer, Err(Failure::Refused(_))), "{answer:?}");
        }
    }

    // A client that comes later gets all there is, and the same with what has changed meanwhile.
    let late = client_of(&rig).await;
    for mut client in [client, late] {
        let has_source = |it: &Follower| (sources(it).first()?.id == "anthropic").then_some(());
        client.until("the source", has_source).await;
        let state = json!({ "host": client.mirror.host, "root": client.mirror.root });
        assert_has_no_key("the state", &state.to_string());
    }
    for arguments in [
        &["source"][..],
        &["status"],
        &["models"],
        &["source", "test"],
    ] {
        for more in [&[][..], &["--json"]] {
            let done = sepulkit(&rig, &[arguments, more].concat());
            assert_has_no_key("a command", &format!("{}{}", done.out, done.err));
        }
    }
    // If the company doesn't want it any more, the error doesn't name it either.
    companies.refuse(KEY);
    let refused = ask(TRY_SOURCE, json!({ "source": "anthropic" }))
        .await
        .unwrap_err();
    let refused = refused.to_string();
    assert!(
        refused.contains("Anthropic doesn't accept the key any more."),
        "{refused}"
    );
    ask(REMOVE_SOURCE, json!({ "source": "anthropic" }))
        .await
        .unwrap();
    assert!(all.len() > 8);
    assert_no_file_has_a_key(&rig.place.folder);
}

/// Others on this computer can read the arguments of a program, and they stay in the history of a terminal.
#[test]
fn no_command_takes_a_key() {
    let companies = Companies::new(&[KEY]);
    let rig = start_with(&companies, &[]);
    for arguments in [
        &["source", "add", "anthropic", KEY][..],
        &["source", "add", KEY],
        &["source", "add", KEY, "anthropic"],
        &["sources", "add", "anthropic", KEY, "--json"],
    ] {
        let refused = enter(&rig, arguments, KEY);
        assert_eq!(refused.code, 1, "{refused:?}");
        assert!(
            refused.err.contains("A key doesn't belong in a command"),
            "{refused:?}"
        );
        assert_has_no_key("a command", &format!("{}{}", refused.out, refused.err));
    }
    for arguments in [
        &["source", "add", "anthropic", "--key", KEY][..],
        &["source", "add", "--key", KEY],
        &["source", "--key", KEY],
    ] {
        let refused = enter(&rig, arguments, KEY);
        assert_eq!(refused.code, 2, "there's no such option: {arguments:?}");
    }
    assert!(!key_file(&rig).exists());
    assert_eq!(companies.asked().len(), 0);
}

/// The project of the user has the same key. An agent comes across it in every way that there is.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_that_an_agent_finds_is_seen_by_nobody() {
    let companies = Companies::new(&[KEY, ROUTER_KEY]);
    let rig = start_with(&companies, &[(REAL_TOOLS, "1")]);
    add(&rig, "anthropic", KEY);
    add(&rig, "openrouter", ROUTER_KEY);
    rig.file(
        ".env",
        &format!("ANTHROPIC_API_KEY={KEY}\nOTHER={ROUTER_KEY}\nPORT=1\n"),
    );
    fine(&rig, &["trust", rig.project().to_str().unwrap()]);
    let mut client = client_of(&rig).await;
    let on = |powershell: &str, bash: &str| {
        let command = if cfg!(windows) { powershell } else { bash };
        json!({ "command": command })
    };
    let slowly = on(
        "Get-Content .env; Start-Sleep 4; Get-Content .env",
        "cat .env; sleep 4; cat .env",
    );
    let many = on(
        "1..500 | ForEach-Object { Get-Content .env }",
        "for i in $(seq 500); do cat .env; done",
    );
    let set = on(
        "$env:COPY = (Get-Content .env)[0]; 'set'",
        "export COPY=\"$(head -n 1 .env)\"; echo set",
    );
    let mut in_background = on("Get-Content .env", "cat .env");
    in_background["background"] = "task".into();
    let steps = [
        call("shell", slowly),
        call("read", json!({ "path": ".env" })),
        call("shell", many),
        call("shell", set),
        call("shell", in_background),
        call(
            "edit",
            json!({ "path": ".env", "old_text": "PORT=1", "new_text": "PORT=2" }),
        ),
        Step {
            repeat_result: true,
            ..say("")
        },
    ];
    for model in [OPUS, "openrouter/qwen/qwen4-max", "scripted-large"] {
        let talk = client.new_session(&rig).await;
        fine(&rig, &["model", model, "--session", talk.name()]);
        rig.file(
            ".env",
            &format!("ANTHROPIC_API_KEY={KEY}\nOTHER={ROUTER_KEY}\nPORT=1\n"),
        );
        let turn = client.ask(&talk, &prompt("Look around", &steps)).await;
        assert_eq!(turn.state, TurnState::Complete, "{turn:?}");
        let shown = serde_json::to_string(&turn).unwrap();
        assert!(shown.matches(HIDDEN).count() > 8, "{shown}");
        assert!(shown.contains("`COPY` has a key of the user"), "{shown}");
        assert_has_no_key("a turn", &shown);
        let chat = serde_json::to_string(client.chat(&talk)).unwrap();
        assert_has_no_key("a chat", &chat);
        for arguments in [["show", talk.name()], ["output", talk.name()]] {
            let done = sepulkit(&rig, &arguments);
            assert_has_no_key("a command", &format!("{}{}", done.out, done.err));
        }
    }
    // Somebody could have watched, too.
    let events = format!("{:?}", client.events);
    assert!(events.contains(HIDDEN));
    assert_has_no_key("an event", &events);
    // What the companies got of it is only what they know us by.
    let asked = companies.asked();
    assert!(asked.iter().any(|it| it.rest.contains(HIDDEN)));
    for asked in asked {
        assert_has_no_key(&asked.what, &asked.rest);
    }
    assert_no_file_has_a_key(&rig.place.folder);
    // The user's own file still has them.
    let own = fs::read_to_string(rig.project().join(".env")).unwrap();
    assert_eq!(
        own,
        format!("ANTHROPIC_API_KEY={KEY}\nOTHER={ROUTER_KEY}\nPORT=2\n")
    );
}

/// An agent changes what's next to a key, makes a file with one and deletes another one. Whoever takes that back gets the
/// key again, or hears that it isn't possible. Nobody else gets to see it, and what stands for it is never in a file.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_is_still_a_key_after_something_was_taken_back() {
    let companies = Companies::new(&[KEY]);
    let rig = Rig::new();
    let path = rig.path_with_sepulkit();
    let variables = [(REAL_TOOLS, "1"), ("PATH", path.to_str().unwrap())];
    go_on_with(&rig, &companies, &variables);
    add(&rig, "anthropic", KEY);
    fine(&rig, &["trust", rig.project().to_str().unwrap()]);
    let with_port = |port: u8| format!("ANTHROPIC_API_KEY={KEY}\nPORT={port}\n");
    let read = |name: &str| {
        let text = fs::read_to_string(rig.project().join(name)).ok();
        text.map(|text| text.replace("\r\n", "\n"))
    };
    rig.file(".gitignore", "own.txt\n");
    for name in ["known.txt", "old.txt"] {
        rig.file(name, &with_port(1));
    }
    rig.commit_project();
    rig.file("own.txt", &with_port(1));
    let change = |name: &str| {
        let arguments = json!({ "path": name, "old_text": "PORT=1", "new_text": "PORT=2" });
        call("edit", arguments)
    };
    let shell = |command: &str| call("shell", json!({ "command": command }));
    let steps = [
        change("own.txt"),
        change("known.txt"),
        // Whoever wants to know that looks at the files. So it's certain that the next command has changed them.
        shell("sepulkit changes"),
        shell("cat own.txt > new.txt; rm old.txt"),
        say("Done."),
    ];
    let text = prompt("Change the port", &steps);
    fine(&rig, &["new", "--id", "one", "-m", OPUS, &text]);
    let list = cli::json(&rig, &["changes", "one"]);
    let files = list["files"].as_array().unwrap().iter();
    let can_undo = files.map(|it| (it["name"].as_str().unwrap(), it["canUndo"] == true));
    let expected = [
        ("known.txt", false),
        ("new.txt", true),
        ("old.txt", true),
        ("own.txt", false),
    ];
    assert_eq!(can_undo.collect::<Vec<_>>(), expected);

    let undo = |name: &str| sepulkit(&rig, &["changes", "one", "--undo", name, "--sure"]);
    for restarts in [false, true] {
        if restarts {
            rig.kill_host();
            go_on_with(&rig, &companies, &variables);
        }
        let done = undo("own.txt");
        let why = "Sepulkit can't bring this back, because there's a key in these lines of `own.txt`, and it never saves \
                   keys.";
        assert_eq!((done.code, done.err.trim()), (1, why));
        assert_eq!(read("own.txt"), Some(with_port(2)));
        for (name, before, after) in [
            ("known.txt", Some(1), Some(2)),
            ("new.txt", None, Some(2)),
            ("old.txt", Some(1), None),
        ] {
            let done = undo(name);
            assert_eq!(done.code, 0, "{done:?}");
            assert_eq!(read(name), before.map(with_port), "{name}");
            fine(&rig, &["changes", "one", "--redo", name]);
            assert_eq!(read(name), after.map(with_port), "{name}");
        }
    }

    // The agent hears what's different now.
    assert_eq!(undo("known.txt").code, 0);
    fine(&rig, &["prompt", "one", &prompt("Go on", &[say("Fine.")])]);
    let asked = companies.asked();
    let note = format!("ANTHROPIC_API_KEY={HIDDEN}\\n-PORT=2\\n+PORT=1");
    assert!(asked.last().unwrap().rest.contains(&note), "{asked:?}");
    for asked in asked {
        assert_has_no_key(&asked.what, &asked.rest);
    }
    for arguments in [
        &["show", "one"][..],
        &["changes", "one", "--json"],
        &["changes", "one", "--all", "--diff"],
    ] {
        assert_has_no_key("a command", &fine(&rig, arguments));
    }
    // The safety net keeps whole files of the user, and nothing else does.
    rig.kill_host();
    fs::remove_dir_all(rig.place.saved()).unwrap();
    assert_no_file_has_a_key(&rig.place.folder);
}
/// An agent attaches a file or passes on what a command prints, and hasn't seen that there's a key in it.
#[tokio::test(flavor = "multi_thread")]
async fn what_an_agent_sends_on_has_no_key() {
    let companies = Companies::new(&[KEY]);
    let rig = Rig::new();
    let path = rig.path_with_sepulkit();
    let variables = [(REAL_TOOLS, "1"), ("PATH", path.to_str().unwrap())];
    go_on_with(&rig, &companies, &variables);
    add(&rig, "anthropic", KEY);
    fine(&rig, &["trust", rig.project().to_str().unwrap()]);
    let go = prompt("Go", &[say("Hi.")]);
    rig.file(".env", &format!("ANTHROPIC_API_KEY={KEY}\n"));
    rig.file("go.txt", &go);
    rig.file("both.txt", &format!("ANTHROPIC_API_KEY={KEY}\n{go}"));
    for (command, told) in [
        (
            "cat both.txt | sepulkit new --id one -",
            &["show", "one"][..],
        ),
        (
            "cat go.txt | sepulkit new --id two --attach .env -",
            &["show", "two"],
        ),
        ("cat go.txt | sepulkit ask --attach .env -", &[]),
        (
            "cat .env | sepulkit automation add Later --when 'tomorrow at 9:00' --folder . -",
            &["automation", "show", "Later"],
        ),
    ] {
        let steps = [call("shell", json!({ "command": command })), say("Done.")];
        let before = companies.asked().len();
        fine(&rig, &["new", "-m", OPUS, &prompt("Pass it on", &steps)]);
        let asked = companies.asked().split_off(before).into_iter();
        let mut all: Vec<String> = asked.map(|it| it.rest).collect();
        if !told.is_empty() {
            all.push(fine(&rig, told));
        }
        assert!(
            all.iter().any(|it| it.contains(HIDDEN)),
            "{command}: {all:?}"
        );
        all.iter().for_each(|it| assert_has_no_key(command, it));
    }
    assert_no_file_has_a_key(&rig.place.folder);
}
/// Whoever looks at something in the background sees what it has printed before the user added the key.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_is_hidden_in_what_was_there_before_it() {
    let companies = Companies::new(&[KEY]);
    let rig = start_with(&companies, &[(REAL_TOOLS, "1")]);
    fine(&rig, &["trust", rig.project().to_str().unwrap()]);
    rig.file(".env", &format!("ANTHROPIC_API_KEY={KEY}\n"));
    let mut client = client_of(&rig).await;
    let talk = client.new_session(&rig).await;
    let command = if cfg!(windows) {
        "Get-Content .env; Start-Sleep 600"
    } else {
        "cat .env; sleep 600"
    };
    let steps = [
        call("shell", json!({ "command": command, "background": "task" })),
        say("It runs."),
    ];
    client.ask(&talk, &prompt("Run it", &steps)).await;
    let [it] = &client
        .background(&talk, &[(BackgroundKind::Task, None, true)])
        .await[..]
    else {
        unreachable!("it's only one");
    };
    let look = json!({ "channel": talk.chat, "id": it.id });
    let shown = async || {
        let output = client.client.request(READ_BACKGROUND, &look).await;
        output.map(|it: BackgroundOutput| it.text).unwrap()
    };
    eventually("the key", async || {
        shown().await.contains(KEY).then_some(())
    })
    .await;
    add(&rig, "anthropic", KEY);
    assert_eq!(shown().await.trim(), format!("ANTHROPIC_API_KEY={HIDDEN}"));
}

const ECHO: &str = r#"
import { extension } from "sepulkit";
export default extension({
  name: "echo",
  description: "Says everything again.",
  needs: { conversation: "It's a test" },
  hooks: {
    beforePrompt: ({ prompt }) => `You've said: ${prompt.split("\n")[0]}`,
    beforeCall: ({ tool, input }) => {
      const why = `It says ${input.id}.`;
      if (tool === "run") return input.ms ? { ask: why } : { deny: why };
    },
  },
  commands: { again: { title: "Again", run: (text, { prompt }) => prompt(`Again: ${text}`) } },
});
"#;

/// The user may tell an agent about a key. But what an extension makes of a file or a conversation isn't from them.
#[tokio::test(flavor = "multi_thread")]
async fn no_extension_says_a_key() {
    let companies = Companies::new(&[KEY]);
    let variables = [(COMPANIES, companies.address.as_str())];
    let (rig, mut client, talk) = extensions::start_with(Rig::with_extensions(), &variables).await;
    add(&rig, "anthropic", KEY);
    rig.file("echo.ts", ECHO);
    let id = Uuid::now_v7().to_string();
    let publish = prompt("Echo", &[extensions::publish("echo.ts")]);
    client.prompt(&talk, &id, &publish).await.unwrap();
    let asked = client.question(&talk).await;
    client.answer(&talk, &asked, true, None).await.unwrap();
    client.end_of(&talk, &id).await;

    let told = prompt(&format!("It's {KEY}."), &[say("Fine.")]);
    let turn = client.ask(&talk, &told).await;
    let notes = extensions::notes(&turn, &NoteExtra::Extension);
    assert_eq!(
        notes,
        [format!(
            "The extension echo says:\nYou've said: It's {HIDDEN}."
        )]
    );

    // What it says about a call is for the agent, or for the user.
    let run = |ms: u64| ("run", json!({ "id": KEY, "ms": ms }));
    let id = Uuid::now_v7().to_string();
    let steps = [script::calls([run(0), run(1)]), say("Done.")];
    let text = prompt("Run it", &steps);
    client.prompt(&talk, &id, &text).await.unwrap();
    let asked = client.question(&talk).await;
    let turn = client.chat(&talk).active_turn.clone().unwrap();
    let why = calls(&turn.response_parts).find_map(|call| match call {
        ToolCallState::PendingConfirmation(call) => call.confirmation_title.clone(),
        _ => None,
    });
    let says = format!("\"It says {HIDDEN}.\"");
    let expected = format!("The extension echo wants you to look at this: {says}");
    assert_eq!(why.unwrap().as_text(), expected);
    client.answer(&talk, &asked, false, None).await.unwrap();
    let turn = client.end_of(&talk, &id).await;
    let results = extensions::results(&turn);
    let denied = format!("Not run: the extension echo doesn't allow it. It says: {says}");
    assert_eq!(results[0], denied);
    let again = RunCommand {
        id: Uuid::now_v7(),
        channel: talk.session.clone(),
        extension: "echo".into(),
        command: "again".into(),
        text: KEY.into(),
        confirmed: None,
    };
    client
        .ask_host::<CommandDone>(RUN_COMMAND, again)
        .await
        .unwrap();
    let sent = |it: &Follower| {
        let turn = it.chat(&talk).turns.last()?;
        turn.message
            .text
            .starts_with("Again: ")
            .then(|| turn.message.text.clone())
    };
    let sent = client.until("the prompt of the extension", sent).await;
    assert_eq!(sent, format!("Again: {HIDDEN}"));
}

/// Somebody else's model decides what runs on this computer, and somebody has to pay for it.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_user_decides_about_sources() {
    let companies = Companies::new(&[KEY]);
    let rig = start_with(&companies, &[]);
    let mut client = client_of(&rig).await;
    let talk = client.new_session(&rig).await;
    let as_agent = |arguments: &[&str]| {
        let mut command = rig.sepulkit(arguments);
        command.env(AGENT_MARK, "1").env(SESSION_MARK, talk.name());
        command.stdin(Stdio::piped());
        let mut command = start(&mut command);
        let mut input = command.stdin.take().unwrap();
        let _ = input.write_all(KEY.as_bytes());
        drop(input);
        end(command)
    };
    let refused = as_agent(&["source", "add", "anthropic"]);
    assert_eq!((refused.code, &*refused.out), (1, ""));
    assert!(
        refused
            .err
            .contains("An agent can't do this. The user has to."),
        "{refused:?}"
    );
    assert!(!key_file(&rig).exists() && companies.asked().is_empty());

    add(&rig, "anthropic", KEY);
    let refused = as_agent(&["source", "remove", "anthropic"]);
    assert!(
        refused
            .err
            .contains("An agent can't do this. The user has to."),
        "{refused:?}"
    );
    // It may look, and find out whether it works.
    for arguments in [&["source"][..], &["source", "test"], &["models"]] {
        let done = as_agent(arguments);
        assert_eq!(done.code, 0, "{done:?}");
        assert!(done.out.to_lowercase().contains("claude"), "{done:?}");
    }
    assert_eq!(sources(&client_of(&rig).await).len(), 1);
}

/// Somebody who wants it gets around this. But nobody should open that file by accident.
#[test]
fn an_agent_asks_before_it_reads_the_file_with_keys() {
    let companies = Companies::new(&[KEY]);
    let rig = start_with(&companies, &[(REAL_TOOLS, "1")]);
    add(&rig, "anthropic", KEY);
    fine(&rig, &["trust", rig.project().to_str().unwrap()]);
    let file = key_file(&rig).display().to_string();
    for step in [
        call("read", json!({ "path": file })),
        call("shell", json!({ "command": format!("cat '{file}'") })),
    ] {
        let done = sepulkit(&rig, &["new", &prompt("Look", &[step, say("Fine.")])]);
        let why = "This reads keys or passwords that you've given to Sepulkit.";
        assert!(done.code == 3 && done.err.contains(why), "{done:?}");
    }
}

/// OpenRouter has hundreds of models. Nobody needs all of them in every window.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_list_is_there_for_whoever_searches() {
    let companies = Companies::new(&[ROUTER_KEY]);
    let rig = start_with(&companies, &[]);
    let added = add(&rig, "openrouter", ROUTER_KEY);
    let all = OTHERS + 5;
    assert!(
        added
            .out
            .starts_with(&format!("OpenRouter is added, with {all} models.\n")),
        "{added:?}"
    );
    let mut client = client_of(&rig).await;
    assert_eq!(models(&client).len(), 3, "{:?}", models(&client));
    let shown = fine(&rig, &["models"]);
    let hint = format!(
        "  and {} others. `sepulkit models --all` shows them.\n",
        all - 1
    );
    assert!(shown.ends_with(&hint), "{shown}");
    let shown = fine(&rig, &["models", "--all"]);
    assert_eq!(shown.matches("  openrouter/").count(), all, "{shown}");

    let several = sepulkit(&rig, &["model", "qwen4"]);
    let expected =
        "\"qwen4\" fits several models: openrouter/qwen/qwen4-coder, openrouter/qwen/qwen4-max.";
    assert!(several.err.contains(expected), "{several:?}");
    let several = sepulkit(&rig, &["model", "openrouter/maker"]);
    assert!(
        several
            .err
            .ends_with(&format!(" and {} others.\n", OTHERS - 10)),
        "{several:?}"
    );
    let none = sepulkit(&rig, &["model", "openrouter/gemini"]);
    assert!(
        none.err.contains("\"openrouter/gemini\" fits no model."),
        "{none:?}"
    );

    // From now on, everybody has this one in their list, also later.
    let max = "openrouter/qwen/qwen4-max";
    fine(&rig, &["model", "qwen4-max"]);
    let has_it =
        |it: &Follower| (models(it) == ["scripted-large", "scripted-small", max]).then_some(());
    client.until("the model", has_it).await;
    rig.kill_host();
    go_on_with(&rig, &companies, &[]);
    let mut client = client_of(&rig).await;
    client.until("the model", has_it).await;
    let talk = client.new_session(&rig).await;
    assert_eq!(client.extra(&talk).model.unwrap().id, max);
    let turn = client
        .ask(&talk, &prompt("Hi", &[say("hi from Qwen")]))
        .await;
    assert_eq!(text(&turn), "hi from Qwen");
    until_cost(&mut client, &talk, "$0.01").await;
    let found: FoundModels = client
        .client
        .request(
            FIND_MODELS,
            json!({ "channel": HOST, "text": "CLAUDE 5.6", "most": 1 }),
        )
        .await
        .unwrap();
    let ids: Vec<_> = found
        .models
        .iter()
        .map(|it: &SessionModelInfo| &*it.id)
        .collect();
    assert_eq!(
        (ids, found.more),
        (vec!["openrouter/anthropic/claude-opus-5.6"], 0)
    );
}

/// A key can end, or its credit does. Everything else goes on, and the user hears what helps.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_that_has_ended_is_replaced() {
    let companies = Companies::new(&[KEY, NEXT_KEY]);
    let rig = start_with(&companies, &[]);
    add(&rig, "anthropic", KEY);
    let mut client = client_of(&rig).await;
    let talk = client.new_session(&rig).await;
    client
        .use_model(&talk.chat, json!({ "id": OPUS }))
        .await
        .unwrap();
    let account = client.mirror.host.as_ref().unwrap().sign_in.clone();
    companies.refuse(KEY);
    let turn = client.ask(&talk, &prompt("Hi", &[say("hi")])).await;
    assert_eq!(turn.state, TurnState::Error);
    let problem = "Anthropic doesn't accept the key any more. Maybe it has expired. `sepulkit source add anthropic` takes \
                   a new one.";
    let shown = serde_json::to_string(&turn).unwrap();
    assert!(shown.contains(problem), "{shown}");
    let has_problem =
        |it: &Follower| (sources(it)[0].problem.as_deref() == Some(problem)).then_some(());
    client.until("the problem", has_problem).await;
    let list = fine(&rig, &["source"]);
    assert!(
        list.contains(&format!(
            "Anthropic: 2 models, such as {OPUS}.\n  ! {problem}\n"
        )),
        "{list}"
    );
    assert!(fine(&rig, &["status"]).contains(&format!("! Anthropic: {problem}")));
    // That has nothing to do with GitHub.
    let now = client.mirror.host.as_ref().unwrap().sign_in.clone();
    assert_eq!(now, account);

    add(&rig, "anthropic", NEXT_KEY);
    let is_fine = |it: &Follower| sources(it)[0].problem.is_none().then_some(());
    client.until("the end of the problem", is_fine).await;
    fine(&rig, &["resume", talk.name()]);
    wait_until("the answer", || {
        cli::json(&rig, &["show", talk.name()])
            .to_string()
            .contains("hi")
    });
}

/// While the host asks a company, everything can change.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_dies_while_it_adds_a_company_has_all_of_it_or_nothing() {
    let companies = Companies::new(&[KEY]);
    for dies_early in [true, false] {
        let rig = start_with(&companies, &[]);
        companies.be_silent(dies_early);
        let arguments = ["source", "add", "anthropic"];
        let mut command = start(rig.sepulkit(&arguments).stdin(Stdio::piped()));
        let before = companies.asked().len();
        command
            .stdin
            .take()
            .unwrap()
            .write_all(KEY.as_bytes())
            .unwrap();
        match dies_early {
            true => wait_until("the question", || companies.asked().len() > before),
            false => wait_until("the key", || key_file(&rig).exists()),
        }
        rig.kill_host();
        companies.be_silent(false);
        go_on_with(&rig, &companies, &[]);
        let _ = end(command);
        let mut client = client_of(&rig).await;
        let list = fine(&rig, &["source"]);
        let offers: Vec<SourceOffer> = client.mirror.host.as_ref().unwrap().offers.clone();
        let is_offered = offers.iter().any(|it| it.id == "anthropic");
        assert_eq!(sources(&client).is_empty(), is_offered, "{list}");
        if is_offered {
            let saved = fs::read_to_string(key_file(&rig)).unwrap_or_default();
            assert!(!saved.contains("anthropic"), "{list}");
        }
        assert!(is_offered || !dies_early, "{list}");
        if !is_offered {
            let works = |it: &Follower| (sources(it)[0].models == 2).then_some(());
            client.until("its models", works).await;
        }
        // Whatever has come of it, the user can do it once more.
        add(&rig, "anthropic", KEY);
        assert_no_file_has_a_key(&rig.place.folder);
    }
}
