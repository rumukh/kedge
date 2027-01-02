//! Models from another company, beside those of GitHub Copilot or instead of them.

use std::fs;

use ahp_types::state::{ResponsePart, TurnState};
use sepulkit_link::{
    AGENT_MARK, SESSION_MARK,
    extension::{self, HOST, SignIn, UsageExtra},
};
use sepulkit_tests::{
    OTHER_SIGN_IN, REAL_TOOLS, SIGN_IN_FIRST,
    script::{
        ASKED_GITHUB, DELAY, FEWER, Failure, OTHER, OTHER_FAILS, OTHER_SOURCE, Step, call, prompt,
        say,
    },
};
use serde_json::{Value, json};

use crate::{
    asking::wav,
    cli::{self, end, fine, sepulkit, start},
    rig::{Follower, Rig, Talk, text},
};

const COPILOTS: [&str; 2] = ["scripted-large", "scripted-small"];
const OTHERS: [&str; 2] = ["other/scripted-large", "other/scripted-small"];

/// The user has worked with Copilot, and now there's another source as well.
async fn with_both() -> (Rig, Follower) {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    until_models(&mut client, &COPILOTS).await;
    assert_eq!(client.mirror.host.as_ref().unwrap().sources, []);
    rig.kill_host();
    start_host(&rig, &[]);
    let mut client = rig.client().await;
    until_models(&mut client, &[COPILOTS, OTHERS].concat()).await;
    (rig, client)
}

fn start_host(rig: &Rig, more: &[(&str, &str)]) {
    rig.start_host_with(&[&[(OTHER_SOURCE, "1")], more].concat());
}

async fn until_models(client: &mut Follower, expected: &[&str]) {
    let is_it = |it: &Follower| {
        let models = &it.mirror.root.as_ref()?.agents[0].models;
        let ids = models.iter().map(|it| it.id.as_str());
        ids.eq(expected.iter().copied()).then_some(())
    };
    client.until("the models", is_it).await;
}

/// Waits until the other one has this problem, or none.
async fn until_problem(client: &mut Follower, expected: Option<&str>) {
    let is_it = |it: &Follower| {
        let [source] = &it.mirror.host.as_ref()?.sources[..] else {
            return None;
        };
        assert_eq!((&*source.id, &*source.name), OTHER);
        (source.problem.as_deref() == expected).then_some(())
    };
    let what = format!("the problem {expected:?}");
    client.until(&what, is_it).await;
}

fn sign_in(it: &Follower) -> Option<SignIn> {
    Some(it.mirror.host.as_ref()?.sign_in.clone())
}

async fn ask_host(client: &Follower, what: &str) {
    let host = json!({ "channel": HOST });
    client.client.request::<Value>(what, host).await.unwrap();
}

/// How often somebody has wanted something from GitHub.
fn asked_github(rig: &Rig) -> usize {
    let log = fs::read_to_string(rig.place.folder.join(ASKED_GITHUB));
    log.unwrap_or_default().lines().count()
}

/// Something that costs this much, or as many cents.
fn costs(credits: u64) -> String {
    let step = Step {
        credits,
        ..say("Done.")
    };
    prompt("Do it", &[step])
}

pub async fn until_cost(client: &mut Follower, talk: &Talk, expected: &str) {
    let is_it = |it: &Follower| (it.extra(talk).cost?.words() == expected).then_some(());
    client.until(expected, is_it).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_goes_to_another_company_and_back() {
    let (rig, mut client) = with_both().await;
    until_problem(&mut client, None).await;
    let talk = client.new_session(&rig).await;
    for (model, credits, in_turn, in_session) in [
        ("scripted-small", 2, "2 credits", "2 credits"),
        (OTHERS[0], 42, "$0.42", "2 credits and $0.42"),
        ("scripted-large", 1, "1 credit", "3 credits and $0.42"),
        (OTHERS[1], 8, "$0.08", "3 credits and $0.50"),
    ] {
        let model = json!({ "id": model });
        client.use_model(&talk.chat, model.clone()).await.unwrap();
        let turn = client.ask(&talk, &costs(credits)).await;
        let usage: UsageExtra = extension::from_meta(turn.usage.unwrap().meta.as_ref()).unwrap();
        assert_eq!(usage.cost.words(), in_turn);
        until_cost(&mut client, &talk, in_session).await;
        let request = rig.requests().pop().unwrap();
        assert_eq!(json!({ "id": request.model }), model);
    }

    // The next host knows all of it, and new sessions begin with the last one.
    rig.kill_host();
    start_host(&rig, &[]);
    let mut client = rig.client().await;
    client.open(&talk, None).await;
    until_cost(&mut client, &talk, "3 credits and $0.50").await;
    let new = client.new_session(&rig).await;
    assert_eq!(client.extra(&new).model.unwrap().id, OTHERS[1]);

    // Agents can work for each other, whoever is paid for that.
    let mut worker = rig.sepulkit(&["new", "--model", "scripted-small", &costs(3)]);
    let worker = end(start(
        worker.env(AGENT_MARK, "1").env(SESSION_MARK, talk.name()),
    ));
    assert_eq!(worker.code, 0, "{worker:?}");
    let all = "3 credits and $0.08 with another agent since your last word";
    let is_it = |it: &Follower| (it.extra(&talk).together?.words() == all).then_some(());
    client.until("what all have used", is_it).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_that_fails_bothers_nobody_else() {
    let (rig, client) = with_both().await;
    rig.kill_host();
    drop(client);

    // What it had before stays, and the host goes on asking.
    let fails = rig.place.folder.join(OTHER_FAILS);
    fs::write(&fails, "Nothing answers there.").unwrap();
    start_host(&rig, &[]);
    let mut client = rig.client().await;
    until_problem(&mut client, Some("Nothing answers there.")).await;
    until_models(&mut client, &[COPILOTS, OTHERS].concat()).await;
    let talk = client.new_session(&rig).await;
    for model in [COPILOTS[1], OTHERS[1]] {
        let model = json!({ "id": model });
        client.use_model(&talk.chat, model).await.unwrap();
        let turn = client.ask(&talk, &prompt("Hi", &[say("hi")])).await;
        assert_eq!(text(&turn), "hi");
    }
    fs::remove_file(&fails).unwrap();
    until_problem(&mut client, None).await;
}

/// For Sepulkit, signing in means GitHub. The key of another company has nothing to do with that.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_key_ends_no_sign_in() {
    let (rig, mut client) = with_both().await;
    fs::write(rig.place.folder.join(OTHER_FAILS), "This key is wrong.").unwrap();
    ask_host(&client, extension::SIGN_IN).await;
    let is_signed_in =
        |it: &Follower| matches!(sign_in(it)?, SignIn::SignedIn { .. }).then_some(());
    client.until("the account", is_signed_in).await;

    let talk = client.new_session(&rig).await;
    client
        .use_model(&talk.chat, json!({ "id": OTHERS[0] }))
        .await
        .unwrap();
    let step = Step {
        error: Some(Failure::SignInNeeded),
        ..Step::default()
    };
    let turn = client.ask(&talk, &prompt("Hi", &[step])).await;
    assert_eq!(turn.state, TurnState::Error);
    let Some(ResponsePart::Error(problem)) = turn.response_parts.last() else {
        panic!("{turn:?}");
    };
    assert_eq!(problem.error.error_type, "notAllowed");
    // The list, too.
    sepulkit(
        &rig,
        &[
            "ask",
            "-m",
            OTHERS[0],
            &prompt(
                "Hi",
                &[Step {
                    error: Some(Failure::Rejected("No.".into())),
                    ..Step::default()
                }],
            ),
        ],
    );
    until_problem(&mut client, Some("This key is wrong.")).await;
    assert_eq!(is_signed_in(&client), Some(()));
}

/// GitHub's own program has 160 MB, and who has other models doesn't need it.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_has_to_sign_in_to_github() {
    let rig = Rig::new();
    start_host(&rig, &[(SIGN_IN_FIRST, "1")]);
    let mut client = rig.client().await;
    until_models(&mut client, &OTHERS).await;
    let is_ready = |it: &Follower| it.mirror.host.as_ref()?.preparing.is_none().then_some(());
    client.until("the end of the preparations", is_ready).await;
    assert_eq!(sign_in(&client), Some(SignIn::Unknown));
    let status = fine(&rig, &["status"]);
    let expected = "You work with models from Another company, and you aren't signed in to GitHub.";
    assert!(status.contains(expected), "{status}");
    let talk = client.new_session(&rig).await;
    client.ask(&talk, &costs(7)).await;
    until_cost(&mut client, &talk, "$0.07").await;
    let small = json!({ "id": COPILOTS[1] });
    let refused = client.use_model(&talk.chat, small).await.unwrap_err();
    let expected_now = "Sepulkit doesn't know any models yet. Sign in to get them.";
    assert_eq!(refused.to_string(), expected_now);
    let refused = sepulkit(&rig, &["web", "search", "Is it?"]);
    let expected_now = "The search of the web comes from GitHub, and you aren't signed in there.";
    assert!(refused.err.contains(expected_now), "{refused:?}");
    assert_eq!(asked_github(&rig), 0);

    // Once somebody wants it, it's there. And when they don't want it any more, it's gone.
    ask_host(&client, extension::SIGN_IN).await;
    until_models(&mut client, &[COPILOTS, OTHERS].concat()).await;
    assert!(asked_github(&rig) > 0);
    let old = client.new_session(&rig).await;
    for channel in [&*old.chat, HOST] {
        let small = json!({ "id": COPILOTS[1] });
        client.use_model(channel, small).await.unwrap();
    }
    ask_host(&client, extension::SIGN_OUT).await;
    until_models(&mut client, &OTHERS).await;
    let status = fine(&rig, &["status"]);
    assert!(status.contains(expected), "{status}");
    rig.kill_host();
    let asked = asked_github(&rig);
    start_host(&rig, &[(SIGN_IN_FIRST, "1")]);
    let mut client = rig.client().await;
    until_problem(&mut client, None).await;
    until_models(&mut client, &OTHERS).await;
    client.open(&talk, None).await;
    client.ask(&talk, &costs(7)).await;
    // What's left from that time says what it needs, and asks nobody.
    client.open(&old, None).await;
    let turn = client.ask(&old, &costs(1)).await;
    let Some(ResponsePart::Error(problem)) = turn.response_parts.last() else {
        panic!("{turn:?}");
    };
    let expected = "This model is from GitHub Copilot, and you aren't signed in there.";
    let problem = (&*problem.error.error_type, &*problem.error.message);
    assert_eq!(problem, ("signInNeeded", expected));
    let refused = sepulkit(&rig, &["ask", "Why?"]);
    assert!(refused.err.contains(expected), "{refused:?}");
    assert_eq!(asked_github(&rig), asked);
    assert_eq!(sign_in(&client), Some(SignIn::Unknown));
}

/// They had nothing else then, so the models were still in the list. The host has to ask GitHub once to find out
/// that they're of no use any more.
#[tokio::test(flavor = "multi_thread")]
async fn who_has_signed_out_before_does_not_get_copilot_back() {
    let rig = Rig::new();
    rig.start_host_with(&[(SIGN_IN_FIRST, "1")]);
    let mut client = rig.client().await;
    ask_host(&client, extension::SIGN_IN).await;
    until_models(&mut client, &COPILOTS).await;
    ask_host(&client, extension::SIGN_OUT).await;
    let is_out = |it: &Follower| matches!(sign_in(it)?, SignIn::SignedOut { .. }).then_some(());
    client.until("the end of the sign-in", is_out).await;
    until_models(&mut client, &COPILOTS).await;
    rig.kill_host();

    start_host(&rig, &[(SIGN_IN_FIRST, "1")]);
    let mut client = rig.client().await;
    until_models(&mut client, &OTHERS).await;
    let asked = asked_github(&rig);
    assert!(asked > 0);
    rig.kill_host();
    start_host(&rig, &[(SIGN_IN_FIRST, "1")]);
    let mut client = rig.client().await;
    until_problem(&mut client, None).await;
    fine(&rig, &["ask", "Why?"]);
    assert_eq!(asked_github(&rig), asked);
}

/// They've never signed out here, so they still want it. And once they do, it's gone.
#[tokio::test(flavor = "multi_thread")]
async fn copilot_stays_when_the_sign_in_of_another_program_ends() {
    let rig = Rig::new();
    let with_github_cli = [(SIGN_IN_FIRST, "1"), (OTHER_SIGN_IN, "1")];
    rig.start_host_with(&with_github_cli);
    until_models(&mut rig.client().await, &COPILOTS).await;
    let both = [COPILOTS, OTHERS].concat();
    for is_signed_in in [true, false, true, false] {
        rig.kill_host();
        start_host(
            &rig,
            if is_signed_in {
                &with_github_cli
            } else {
                &with_github_cli[..1]
            },
        );
        let mut client = rig.client().await;
        let is_it = |it: &Follower| match sign_in(it)? {
            SignIn::SignedIn { .. } => is_signed_in.then_some(()),
            SignIn::SignedOut { .. } => (!is_signed_in).then_some(()),
            _ => None,
        };
        client.until("the account", is_it).await;
        until_models(&mut client, &both).await;
    }
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    let small = json!({ "id": COPILOTS[1] });
    client.use_model(&talk.chat, small).await.unwrap();
    let step = Step {
        error: Some(Failure::SignInNeeded),
        ..Step::default()
    };
    client.ask(&talk, &prompt("Hi", &[step])).await;
    let until_problem = async |client: &mut Follower, expected: Option<&str>| {
        let is_it = |it: &Follower| match sign_in(it)? {
            SignIn::SignedOut { problem } => (problem.as_deref() == expected).then_some(()),
            _ => None,
        };
        client.until("what's wrong with the sign-in", is_it).await;
    };
    until_problem(&mut client, Some("Sign in first.")).await;
    ask_host(&client, extension::SIGN_OUT).await;
    until_models(&mut client, &OTHERS).await;
    until_problem(&mut client, None).await;
}
/// As it always was for those who have nothing else.
#[tokio::test(flavor = "multi_thread")]
async fn after_signing_out_the_sign_in_of_another_program_counts() {
    let rig = Rig::new();
    let with_github_cli = [(SIGN_IN_FIRST, "1"), (OTHER_SIGN_IN, "1")];
    start_host(&rig, &with_github_cli);
    let mut client = rig.client().await;
    until_models(&mut client, &OTHERS).await;
    assert_eq!(sign_in(&client), Some(SignIn::Unknown));
    let both = [COPILOTS, OTHERS].concat();
    for (what, is_own) in [(extension::SIGN_IN, true), (extension::SIGN_OUT, false)] {
        ask_host(&client, what).await;
        let is_it = |it: &Follower| match sign_in(it)? {
            SignIn::SignedIn { through, .. } => (through.is_none() == is_own).then_some(()),
            _ => None,
        };
        client.until(what, is_it).await;
        until_models(&mut client, &both).await;
    }
    rig.kill_host();
    start_host(&rig, &with_github_cli);
    let mut client = rig.client().await;
    until_problem(&mut client, None).await;
    until_models(&mut client, &both).await;
}

/// That's another company with another price.
#[tokio::test(flavor = "multi_thread")]
async fn sepulkit_goes_nowhere_else_by_itself() {
    let (rig, client) = with_both().await;
    // The same name still means the same model.
    for (name, expected) in [("small", COPILOTS[1]), ("other/small", OTHERS[1])] {
        let answer = cli::json(&rig, &["ask", "-m", name, "Who?"]);
        assert_eq!(answer["model"]["id"], expected);
    }
    client
        .use_model(HOST, json!({ "id": OTHERS[1] }))
        .await
        .unwrap();
    let sound = rig.project().join("bell.wav");
    fs::write(&sound, wav()).unwrap();
    let sound = sound.to_str().unwrap();
    let deaf = sepulkit(&rig, &["ask", "--attach", sound, "What's this?"]);
    let expected = "None of the models from Another company can hear recordings. From elsewhere, these can: \
                    scripted-large.";
    assert!(deaf.err.contains(expected), "{deaf:?}");
    assert_eq!(rig.requests().len(), 2);
    let ask = ["ask", "--attach", sound, "-m", "scripted-large", "And now?"];
    let heard = sepulkit(&rig, &ask);
    assert_eq!(heard.err, "Scripted large, 0.02 credits\n");
    let answer = cli::json(&rig, &["ask", "Why?"]);
    assert_eq!(answer["model"], json!({ "id": OTHERS[1] }));
    let cost = json!({ "amount": 0.02, "unit": "copilot_ai_credit", "dollars": 0.0002 });
    assert_eq!(answer["cost"], cost);

    // The chosen one doesn't exist any more.
    rig.kill_host();
    fs::write(rig.place.folder.join(FEWER), "").unwrap();
    start_host(&rig, &[]);
    let mut client = rig.client().await;
    until_models(&mut client, &[COPILOTS[0], OTHERS[0]]).await;
    let next = |it: &Follower| {
        let model = it.mirror.host.as_ref()?.model.as_ref()?;
        (model.id == OTHERS[0]).then_some(())
    };
    client.until("the next model", next).await;

    // And now, all of that source is gone.
    rig.kill_host();
    rig.start_host();
    let mut client = rig.client().await;
    until_models(&mut client, &COPILOTS[..1]).await;
    let asked = rig.requests().len();
    let talk = client.new_session(&rig).await;
    let extra = client.extra(&talk);
    assert_eq!(extra.model.unwrap().id, OTHERS[1]);
    assert!(extra.model_missing);
    let refused = sepulkit(&rig, &["ask", "Why?"]);
    let expected = "The usual model other/scripted-small isn't there any more.";
    assert!(refused.err.contains(expected), "{refused:?}");
    assert_eq!(rig.requests().len(), asked);
}

/// Another company gets to read what an agent knows, and wants money of its own. So only the user goes there.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_stays_with_its_company() {
    let (rig, client) = with_both().await;
    rig.kill_host();
    drop(client);
    let path = rig.path_with_sepulkit();
    start_host(&rig, &[(REAL_TOOLS, "1"), ("PATH", path.to_str().unwrap())]);
    let hello = |title: &str| prompt(title, &[say("Hi.")]);
    rig.file("go.txt", &hello("Go"));
    fine(&rig, &["trust"]);
    let runs = |command: &str| {
        let steps = [call("shell", json!({ "command": command })), say("Done.")];
        prompt("Give it away", &steps)
    };
    let model_of = |session: &str| {
        let models = cli::json(&rig, &["model", "--session", session]);
        models["current"].as_str().unwrap().to_owned()
    };
    let [copilots, others] = [("small", COPILOTS[1]), ("other/large", OTHERS[0])];

    // Without a word about it, whatever an agent starts is from the same company as its own model, also if the user
    // has just gone to another one.
    for (agent, (name, _)) in [("one", copilots), ("two", others)] {
        fine(&rig, &["new", "--id", agent, "-m", name, &hello(agent)]);
    }
    for (agent, helper, (_, expected)) in [("one", "three", copilots), ("two", "four", others)] {
        let command = format!("cat go.txt | sepulkit new --id {helper} -");
        fine(&rig, &["prompt", agent, &runs(&command)]);
        assert_eq!(model_of(helper), expected);
    }
    let later = "sepulkit automation add Later --when 'tomorrow at 9:00' --folder . Look";
    fine(&rig, &["prompt", "one", &runs(later)]);
    let own = ["--when", "tomorrow at 9:00", "--folder", ".", "Look"];
    fine(&rig, &[&["automation", "add", "Own"][..], &own].concat());
    for (name, (_, expected), from) in [
        ("Later", copilots, "GitHub Copilot"),
        ("Own", others, "Another company"),
    ] {
        let shown = fine(&rig, &["automation", "show", name]);
        assert!(
            shown.contains(&format!(", with a model from {from}\n")),
            "{shown}"
        );
        // Whatever new sessions get by now doesn't matter.
        for next in ["large", "other/small"] {
            fine(&rig, &["model", next]);
        }
        fine(&rig, &["automation", "run", name]);
        let chosen = expected
            .replace("small", "large")
            .replace(OTHERS[0], OTHERS[1]);
        assert_eq!(rig.requests().pop().unwrap().model, chosen, "{name}");
    }

    let goes = |to: &str, whose: &str, from: &str, reads: &str| {
        format!(
            "{to}, and {whose} is from {from}. So another company gets to read {reads}, and you pay for it \
             there."
        )
    };
    let to_others =
        |whose: &str, reads: &str| goes("Another company", whose, "GitHub Copilot", reads);
    let to_copilot =
        |whose: &str, reads: &str| goes("GitHub Copilot", whose, "Another company", reads);
    let agents = ("the model of this agent", "this");
    let in_one = ("the model of the session `one`", "all of that session");
    let in_two = ("the model of the session `two`", "all of that session");
    let server = |before: &str, reads: &str| {
        format!(
            "Only `server` knows which model it uses. If that isn't from {before}, another company gets to read \
             {reads}, and you pay for it there."
        )
    };
    let to_server = || server("GitHub Copilot like the model of this agent", "this");
    let go = |command: &str| format!("cat go.txt | sepulkit {command} -");
    for (own, command, expected) in [
        (
            "small",
            go("new -m other/small"),
            to_others(agents.0, agents.1),
        ),
        (
            "small",
            go("ask -m other/small"),
            to_others(agents.0, agents.1),
        ),
        (
            "small",
            go("prompt one -m other/small"),
            to_others(in_one.0, in_one.1),
        ),
        (
            "small",
            "echo '/model other/small' | sepulkit open one".into(),
            to_others(in_one.0, in_one.1),
        ),
        (
            "small",
            "sepulkit model other/small".into(),
            to_others("your usual model", "all new sessions"),
        ),
        (
            "small",
            "sepulkit automation add No --when 'in 5 minutes' -m other/small Look".into(),
            to_others(agents.0, agents.1),
        ),
        (
            "other/small",
            go("new -m large"),
            to_copilot(agents.0, agents.1),
        ),
        // No agent takes anything along to its own company either.
        (
            "other/small",
            "sepulkit model -s one other/small".into(),
            to_others(in_one.0, in_one.1),
        ),
        (
            "small",
            go("new --id two -m large"),
            to_copilot(in_two.0, in_two.1),
        ),
        (
            "small",
            "sepulkit automation add No --when 'every hour' -m other/small Look".into(),
            "It can use up to $2.00 a day.".into(),
        ),
        // Here, nobody knows what another device has.
        // It would go on with the model of this agent.
        (
            "other/small",
            "sepulkit automation change Later --here".into(),
            format!(
                "This uses the model of this agent from {}",
                to_others("the model that it has now", "this")
            ),
        ),
        ("small", go("--on server ask"), to_server()),
        ("small", go("--on server new -m x/small"), to_server()),
        (
            "small",
            "sepulkit --on server model large".into(),
            server(
                "the same company as the usual model there",
                "all new sessions",
            ),
        ),
        (
            "small",
            "sepulkit --on server model -s one large".into(),
            server(
                "the same company as the model of that session",
                "all of that session",
            ),
        ),
    ] {
        let asked = rig.requests().len();
        let done = sepulkit(&rig, &["new", "-m", own, &runs(&command)]);
        assert_eq!(done.code, 3, "{command}: {done:?}");
        assert!(done.err.contains(&expected), "{command}: {done:?}");
        assert_eq!(
            rig.requests().len(),
            asked + 1,
            "only its own one: {command}"
        );
    }
    // The user has gone there themselves, or has allowed everything.
    for (arguments, command) in [
        (&["-m", "small"][..], go("new -m large")),
        (&["-m", "small"], go("ask -m large")),
        (&["-m", "small"], go("prompt two")),
        (&["-m", "small"], go("prompt two -m other/small")),
        (&["-m", "other/small"], go("new -m other/large")),
        (&["-m", "other/small"], go("prompt one -m large")),
        (&["-m", "small", "--allow-all"], go("new -m other/large")),
    ] {
        let runs = runs(&command);
        fine(&rig, &[&["new"], arguments, &[&*runs]].concat());
    }
}

/// An agent takes a small model for a small task. That's no reason why the user's next session should have that one.
#[tokio::test(flavor = "multi_thread")]
async fn the_choice_of_an_agent_is_only_for_what_it_gives_away() {
    let (rig, client) = with_both().await;
    rig.kill_host();
    drop(client);
    let path = rig.path_with_sepulkit();
    start_host(&rig, &[(REAL_TOOLS, "1"), ("PATH", path.to_str().unwrap())]);
    rig.file("go.txt", &prompt("Go", &[say("Hi.")]));
    fine(&rig, &["trust"]);
    let runs = |command: &str| {
        let steps = [call("shell", json!({ "command": command })), say("Done.")];
        prompt("Give it away", &steps)
    };
    let current = |arguments: &[&str]| {
        let models = cli::json(&rig, &[&["model"], arguments].concat());
        models["current"].as_str().unwrap().to_owned()
    };
    let [large, small] = COPILOTS;
    fine(&rig, &["new", "--id", "one", "-m", "large"]);
    for (command, changed) in [
        ("cat go.txt | sepulkit new --id two -m small -", "two"),
        ("sepulkit new --id three -m small", "three"),
        ("sepulkit model -s one small", "one"),
        ("cat go.txt | sepulkit prompt one -m small -", "one"),
    ] {
        fine(&rig, &["model", "-s", "one", "large"]);
        fine(&rig, &["new", &runs(command)]);
        assert_eq!(current(&["-s", changed]), small, "{command}");
        assert_eq!(current(&[]), large, "{command}");
    }
    // That's another matter.
    fine(&rig, &["new", &runs("sepulkit model small")]);
    assert_eq!(current(&[]), small);
}

/// Whoever had two others without Copilot and removes one of them doesn't have to sign in to GitHub because of that.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_source_is_not_taken_for_github() {
    let rig = Rig::new();
    start_host(&rig, &[(SIGN_IN_FIRST, "1")]);
    let mut client = rig.client().await;
    until_models(&mut client, &OTHERS).await;
    let gone = json!({ "model": "gone/model", "effort": null, "max_input_tokens": 200_000, "accepts_images": true });
    rig.kill_host();
    let file = rig.place.folder.join("host.json");
    let memory = fs::read(&file).unwrap();
    let mut memory: Value = serde_json::from_slice(&memory).unwrap();
    memory["model"] = gone;
    fs::write(&file, memory.to_string()).unwrap();
    start_host(&rig, &[(SIGN_IN_FIRST, "1")]);
    let mut client = rig.client().await;
    until_models(&mut client, &OTHERS).await;
    let talk = client.new_session(&rig).await;
    assert!(client.extra(&talk).model_missing);
    let other = json!({ "id": "gone/other" });
    let refused = client.use_model(&talk.chat, other).await.unwrap_err();
    assert_eq!(
        refused.to_string(),
        "There's no model called \"gone/other\"."
    );
    assert_eq!(asked_github(&rig), 0);
}

/// Otherwise, whatever somebody wants right after the start would fail.
#[test]
fn the_first_list_of_another_source_is_worth_waiting_for() {
    let rig = Rig::new();
    start_host(&rig, &[(SIGN_IN_FIRST, "1"), (DELAY, "1500")]);
    let shown = fine(&rig, &["model"]);
    assert!(shown.contains(OTHERS[0]), "{shown}");
}

#[test]
fn an_automation_has_one_limit_for_both() {
    let rig = Rig::new();
    start_host(&rig, &[]);
    let automation = |arguments: &[&str]| fine(&rig, &[&["automation"], arguments].concat());
    let model = ["--model", OTHERS[1]];
    let add = ["add", "News", "--when", "every day at 9", &costs(150)];
    automation(&[&add[..], &model].concat());
    automation(&["run", "News"]);
    let shown = automation(&["show", "News"]);
    let expected = "  It has cost $1.50 today and $1.50 in the last 30 days, at most $2.00 a day";
    assert!(shown.contains(expected), "{shown}");
    automation(&["run", "News"]);
    let stopped = sepulkit(&rig, &["automation", "run", "News"]);
    let expected = "The automation \"News\" has reached its limit of $2.00 a day.";
    assert!(stopped.err.contains(expected), "{stopped:?}");
    assert_eq!(rig.requests().len(), 2);
}
