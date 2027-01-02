//! What an automation needs isn't there any more: its session, its folder or its model.

use ahp_types::state::ResponsePart;
use sepulkit_link::{
    automations::{LostSession, set_folder},
    extension::select_model,
};

use super::*;
use crate::{copilot::Copilot, imports};

async fn delete(client: &Follower, talk: &Talk) {
    let delete = json!({ "channel": talk.session });
    let deleted = client
        .client
        .request::<serde_json::Value>("disposeSession", delete);
    deleted.await.unwrap();
}

/// What a client has to send so that this is its definition from now on.
fn goes_on(
    client: &Follower,
    id: &str,
    change: impl FnOnce(&mut AutomationDefinition),
) -> AutomationDefinitionPatch {
    let old = &find(client, id).unwrap().definition;
    let mut new = old.clone();
    new.enabled = true;
    change(&mut new);
    automations::difference(old, new)
}

/// The user deletes the session where something repeats. After that, it can only fail there. So clients know where it was,
/// and offer new sessions in the same folder.
#[tokio::test(flavor = "multi_thread")]
async fn what_has_lost_its_session_goes_on_in_new_ones() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    let daily = prompt("Look", &[say("Two new issues.")]);
    let daily = define_in(&rig, &talk, "Daily", "every day at 9:00", &daily);
    add(&client, "daily", daily).await.unwrap();
    let place = |it: &Follower| Some(EntryExtra::of(find(it, "daily")?).lost_session);
    let nothing = |it: &Follower| place(it)?.is_none().then_some(());
    client.until("the automation", nothing).await;
    delete(&client, &talk).await;
    client
        .until("the loss of its session", |it| place(it)?.map(drop))
        .await;
    rig.kill_host();
    rig.start_host();
    let mut client = follow(&rig).await;
    let folder = files::uri(&rig.project());
    assert_eq!(
        place(&client),
        Some(Some(LostSession {
            folder: Some(folder.clone()),
            is_chat: false,
        }))
    );

    let run = json!({ "channel": AUTOMATIONS, "automation": format!("{AUTOMATION}daily"), "requestId": "now" });
    let run = client
        .client
        .request::<serde_json::Value>("runAutomation", run);
    let on = goes_on(&client, "daily", |_| {});
    for refused in [
        run.await.map(drop),
        update(&client, "daily", on).await.map(drop),
    ] {
        let refused = refused.unwrap_err().to_string();
        assert!(
            refused.contains("it needs another place first"),
            "{refused}"
        );
    }
    assert_eq!(find(&client, "daily").unwrap().runs, []);
    // It still can have another name, for example.
    let name = AutomationDefinitionPatch {
        title: Some("Every day".into()),
        ..Default::default()
    };
    update(&client, "daily", name).await.unwrap();

    let elsewhere = goes_on(&client, "daily", |it| set_folder(it, Some(folder.clone())));
    update(&client, "daily", elsewhere).await.unwrap();
    let entry = client.until("the automation", |it| {
        find(it, "daily")
            .filter(|it| it.definition.enabled)
            .cloned()
    });
    let extra = EntryExtra::of(&entry.await);
    assert_eq!((extra.lost_session, extra.problem), (None, None));
    set_clock(&rig, &at("08:59:59"));
    let run = ran(&mut client, "daily", 1).await;
    assert_eq!(about(&run).said, "Two new issues.");
    let session = summary_of(&client, &talk_of(&run)).await;
    assert_eq!(session.working_directories, Some(vec![folder]));
}

/// Its session is gone, and its command doesn't work any more either. So the user repairs one after the other: nobody can
/// try a command before it has a place.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_command_does_not_need_a_place_yet() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    let news = rig.project().join("news.txt");
    fs::write(&news, "one").unwrap();
    rig.start_host();
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    let mut daily = define_in(&rig, &talk, "Daily", "every day at 9:00", "Look");
    extra(&mut daily, |it| it.look = Some(LOOK.into()));
    add(&client, "daily", daily).await.unwrap();
    delete(&client, &talk).await;
    let is_lost = |it: &Follower| EntryExtra::of(find(it, "daily")?).lost_session.map(drop);
    client.until("the loss of its session", is_lost).await;
    fs::remove_file(&news).unwrap();
    let folder = files::uri(&rig.project());
    let place =
        |client: &Follower| goes_on(client, "daily", |it| set_folder(it, Some(folder.clone())));
    let refused = update(&client, "daily", place(&client)).await.unwrap_err();
    let refused = refused.to_string();
    assert!(refused.contains("looks first doesn't work"), "{refused}");

    let old = find(&client, "daily").unwrap().definition.clone();
    let mut new = old.clone();
    extra(&mut new, |it| it.look = Some("echo two".into()));
    let new = automations::difference(&old, new);
    let changed = update(&client, "daily", new).await.unwrap();
    assert_eq!(changed.printed, None);
    let has_new_one = |it: &Follower| {
        let look = DefinitionExtra::of(&find(it, "daily")?.definition).look;
        look.filter(|look| look == "echo two").map(drop)
    };
    client.until("the new command", has_new_one).await;
    is_lost(&client).unwrap();
    let changed = update(&client, "daily", place(&client)).await.unwrap();
    assert_eq!(changed.printed.unwrap().trim(), "two");
    let entry = changed.automation.unwrap();
    assert!(entry.definition.enabled && EntryExtra::of(&entry).lost_session.is_none());
}

/// Why it couldn't even begin.
fn is_missing(run: &AutomationRunSummary, problem: &str) {
    let AutomationRunLifecycle::Failed(failed) = &run.lifecycle else {
        panic!("{run:?}");
    };
    assert_eq!(failed.error.message, problem);
    assert_eq!(about(run).said, problem);
}

/// What its session shows of it: the prompt, and nothing but the failure.
async fn is_told(client: &mut Follower, run: &AutomationRunSummary, prompt: &str) -> Talk {
    let talk = talk_of(run);
    client.open(&talk, None).await;
    let [turn] = &client.chat(&talk).turns[..] else {
        panic!("it should be one turn");
    };
    assert_eq!(turn.message.text, prompt);
    assert_eq!(turn.state, TurnState::Error);
    let [ResponsePart::Error(failure)] = &turn.response_parts[..] else {
        panic!("{:?}", turn.response_parts);
    };
    assert_eq!(failure.error.error_type, "missing");
    talk
}

async fn resume(client: &Follower, talk: &Talk, run: &AutomationRunSummary) {
    let resume = json!({ "type": "chat/turnResume", "turnId": about(run).turn });
    act(client, &talk.chat, resume).await;
}

/// The user hears of it like of any other failure, and no model is asked. Once the folder is there again, they can let
/// it go on where they've read that.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_without_its_folder_says_so_like_any_other_failure() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let folder = rig.project().join("gone");
    fs::create_dir(&folder).unwrap();
    let look = prompt("Look", &[say("Two new issues.")]);
    let mut daily = define(&rig, "Issues", "every day at 9:00", &look);
    set_folder(&mut daily, Some(files::uri(&folder)));
    add(&client, "issues", daily).await.unwrap();
    fs::remove_dir(&folder).unwrap();
    set_clock(&rig, &at("08:59:59"));
    let run = ran(&mut client, "issues", 1).await;
    let problem = format!("There's no folder {}.", folder.display());
    is_missing(&run, &problem);

    // The next host knows it, and it's still a single failure.
    rig.kill_host();
    rig.start_host();
    let mut client = follow(&rig).await;
    let mut phone = phone(&rig).await;
    let needs = until_needed(&mut phone, &[(NeedKind::Failed, &problem)]).await;
    assert_eq!(needs[0].title, "Issues");
    assert_eq!(find(&client, "issues").unwrap().runs.len(), 1);
    let talk = is_told(&mut client, &run, &look).await;
    let session = summary_of(&client, &talk).await;
    assert_eq!(session.working_directories, Some(vec![files::uri(&folder)]));
    assert!(!is(&session, SessionStatus::IsRead));
    has_result(&client, &talk, Some((RunEnd::Failed, &problem))).await;
    assert_eq!(rig.requests().len(), 0);

    fs::create_dir(&folder).unwrap();
    resume(&client, &talk, &run).await;
    is_good(&mut client, "issues", &run).await;
    until_needed(&mut phone, &[(NeedKind::Done, "Two new issues.")]).await;
    assert_eq!(find(&client, "issues").unwrap().runs.len(), 1);
    assert_eq!((client.list().await.len(), rig.requests().len()), (1, 1));
}

/// The session where it should go on can't even say so. So a new one says it, and whose problem that is.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_damaged_session_cannot_say_is_told_in_a_new_one() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    client.ask(&talk, &prompt("Hi", &[say("Hello.")])).await;
    let call = prompt("Anna", &[say("Call Anna.")]);
    let once = define_in(&rig, &talk, "Anna", "at 9:00", &call);
    add(&client, "anna", once).await.unwrap();
    rig.kill_host();
    rig.damage(&talk);
    set_clock(&rig, &at("08:59:59"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let run = ran(&mut client, "anna", 1).await;
    let new = is_told(&mut client, &run, &call).await;
    assert_ne!(new.session, talk.session);
    let said = about(&run).said;
    let expected = "The session where this should have gone on can't take it. ";
    let problem = said
        .strip_prefix(expected)
        .unwrap_or_else(|| panic!("{said}"));
    assert!(problem.contains("is damaged"), "{said}");
    assert_eq!(rig.requests().len(), 1);
}

/// They can also say on the page where it should run now. Then it begins there. All that the first session has ever said
/// is outdated, so it goes away, although nobody has read it.
#[tokio::test(flavor = "multi_thread")]
async fn what_could_not_begin_does_so_in_another_folder() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let folder = rig.project().join("gone");
    fs::create_dir(&folder).unwrap();
    let mut once = define(
        &rig,
        "Anna",
        "at 9:00",
        &prompt("Anna", &[say("Call Anna.")]),
    );
    set_folder(&mut once, Some(files::uri(&folder)));
    add(&client, "anna", once).await.unwrap();
    fs::remove_dir(&folder).unwrap();
    set_clock(&rig, &at("08:59:59"));
    let run = ran(&mut client, "anna", 1).await;
    let problem = EntryExtra::of(find(&client, "anna").unwrap()).problem;
    assert_eq!(
        problem,
        Some(format!("There's no folder {}.", folder.display()))
    );

    let here = files::uri(&rig.project());
    let elsewhere = goes_on(&client, "anna", |it| set_folder(it, Some(here.clone())));
    update(&client, "anna", elsewhere).await.unwrap();
    let is_over = |it: &Follower| find(it, "anna").is_none().then_some(());
    client.until("the reminder", is_over).await;
    let old = talk_of(&run).session;
    let new = eventually("both sessions", || async {
        let list = client.list().await;
        let (old, new): (Vec<_>, Vec<_>) = list.into_iter().partition(|it| it.resource == old);
        let is_away = is(old.first()?, SessionStatus::IsArchived);
        is_away.then_some(new)
    })
    .await;
    assert_eq!(new.len(), 1);
    assert_eq!(new[0].working_directories, Some(vec![here]));
    assert!(!is(
        &new[0],
        SessionStatus::IsArchived | SessionStatus::IsRead
    ));
}

/// The provider doesn't have it any more. It's the same for a new session and for one of the user, and there they can
/// choose another one and let it go on.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_without_its_model_says_so_too() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let mut log = imports::new_log(&copilot, &rig, 1);
    log.add("session.model_change", json!({ "newModel": "retired" }));
    log.model = "retired";
    log.prompt("Hi");
    log.reply("Hello.");
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let client = follow(&rig).await;
    let look = prompt("Look", &[say("It's fine.")]);
    let mut new = define(&rig, "New", "every day at 9:00", &look);
    new.session.model = Some(select_model("scripted-small", None));
    add(&client, "new", new).await.unwrap();
    let old = define_in(
        &rig,
        &imports::talk_of(&log),
        "Old",
        "every day at 9:00",
        &look,
    );
    add(&client, "old", old).await.unwrap();
    rig.kill_host();
    let file = rig.place.folder.join("automations.json");
    let saved = fs::read_to_string(&file).unwrap();
    assert!(saved.contains("scripted-small"));
    fs::write(&file, saved.replace("scripted-small", "retired")).unwrap();
    rig.start_host();
    let mut client = follow(&rig).await;
    set_clock(&rig, &at("08:59:59"));

    let run = ran(&mut client, "new", 1).await;
    is_missing(&run, "There's no model called \"retired\".");
    let talk = is_told(&mut client, &run, &look).await;
    // Until they've chosen one, it has the one that new sessions have.
    resume(&client, &talk, &run).await;
    is_good(&mut client, "new", &run).await;

    let run = ran(&mut client, "old", 1).await;
    let problem =
        "The model of this session, \"retired\", doesn't exist any more. Choose another one first.";
    is_missing(&run, problem);
    let talk = talk_of(&run);
    assert_eq!(talk.session, imports::talk_of(&log).session);
    let count = rig.requests().len();
    client.open_all(&talk).await;
    let small = json!({ "id": "scripted-small" });
    client.use_model(&talk.chat, small).await.unwrap();
    resume(&client, &talk, &run).await;
    is_good(&mut client, "old", &run).await;
    assert_eq!(rig.requests().len(), count + 1);
    assert_eq!(rig.requests().last().unwrap().model, "scripted-small");
}

/// Right after its very first start, and also if its memory was damaged, a host doesn't know any models yet. Until it
/// does, it can't say that one doesn't exist.
#[tokio::test(flavor = "multi_thread")]
async fn no_model_is_missing_before_there_is_a_list() {
    let rig = Rig::new();
    let late = rig.place.folder.join(script::LATE);
    set_clock(&rig, &at("08:00:00"));
    fs::write(&late, "").unwrap();
    rig.start_host();
    let client = follow(&rig).await;
    let with = |model: &str| {
        let look = prompt("Look", &[say("It's fine.")]);
        let mut new = define(&rig, "Look", "every day at 9:00", &look);
        new.session.model = Some(select_model(model, None));
        new
    };
    let (there, retired, chosen, ()) = tokio::join!(
        add(&client, "there", with("scripted-small")),
        add(&client, "retired", with("retired")),
        client.use_model(HOST, json!({ "id": "scripted-small" })),
        async {
            // By then, the host has them.
            client.list().await;
            fs::remove_file(&late).unwrap();
        },
    );
    there.unwrap();
    chosen.unwrap();
    let refused = retired.unwrap_err().to_string();
    assert!(
        refused.contains("There's no model called \"retired\"."),
        "{refused}"
    );

    // It's the same for a run that begins then.
    rig.kill_host();
    fs::remove_file(rig.place.folder.join("host.json")).unwrap();
    fs::write(&late, "").unwrap();
    rig.start_host();
    let mut client = follow(&rig).await;
    set_clock(&rig, &at("08:59:59"));
    let begins = |it: &Follower| (!find(it, "there")?.runs.is_empty()).then_some(());
    client.until("a run", begins).await;
    fs::remove_file(&late).unwrap();
    let run = ran(&mut client, "there", 1).await;
    let is_good = matches!(run.lifecycle, AutomationRunLifecycle::Completed(_));
    assert!(is_good, "{run:?}");
}
