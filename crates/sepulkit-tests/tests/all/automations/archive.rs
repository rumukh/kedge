//! The user has put a session into the archive where something repeats. That starts again as soon as they
//! say so, and not because anything else goes on there.

use sepulkit_link::{AGENT_MARK, SESSION_MARK};

use super::{later::left, *};
use crate::{copilot::Copilot, imports};

const BROUGHT_BACK: &str = "You had archived its session. That's back in the list now, but";

/// Whether this one has stopped, and says so with these words.
fn has_stopped(id: &'static str, words: &'static str) -> impl Fn(&Follower) -> Option<()> {
    move |it| {
        let it = find(it, id)?;
        let problem = EntryExtra::of(it).problem?;
        (problem.starts_with(words) && !it.definition.enabled).then_some(())
    }
}

/// The model doesn't want to do this, once.
fn refused(step: Step) -> Step {
    Step {
        fail: 1,
        error: Some(script::Failure::Rejected("No, thanks.".into())),
        ..step
    }
}

async fn is_archived(client: &Follower, talk: &Talk) -> bool {
    is(&summary_of(client, talk).await, SessionStatus::IsArchived)
}

/// One repeats in this session every noon. The user has archived it, and there's a reminder at 9:00 with these steps.
async fn with_a_reminder(rig: &Rig, client: &mut Follower, steps: &[Step]) -> Talk {
    let talk = client.new_session(rig).await;
    let daily = define_in(rig, &talk, "Daily", "every day at 12:00", "Daily");
    add(client, "daily", daily).await.unwrap();
    let anna = define_in(rig, &talk, "Anna", "today at 9:00", &prompt("Anna", steps));
    add(client, "anna", anna).await.unwrap();
    archive(client, &talk).await;
    client
        .until("the stop", has_stopped("daily", ARCHIVED))
        .await;
    talk
}

/// It fails, so there's something to see. If it goes on and has nothing to say after all, the session is back in the
/// archive. But if that's another reminder, there's still something to see.
#[tokio::test(flavor = "multi_thread")]
async fn a_reminder_that_fails_brings_nothing_back_either() {
    for goes_on in [true, false] {
        let rig = Rig::new();
        set_clock(&rig, &at("08:00:00"));
        rig.start_host_with(&[(RETRIES, "0")]);
        let mut client = follow(&rig).await;
        let talk = with_a_reminder(&rig, &mut client, &[refused(say(NOTHING))]).await;
        set_clock(&rig, &at("08:59:59"));
        let run = ran(&mut client, "anna", 1).await;
        client
            .until("the reason", has_stopped("daily", BROUGHT_BACK))
            .await;
        assert!(!is_archived(&client, &talk).await);

        if goes_on {
            let resume = json!({ "type": "chat/turnResume", "turnId": about(&run).turn });
            act(&client, &talk.chat, resume).await;
            client
                .until("the archive", has_stopped("daily", ARCHIVED))
                .await;
            assert!(is_archived(&client, &talk).await);
            continue;
        }
        let quiet = prompt("Quiet", &[say(NOTHING)]);
        let quiet = define_in(&rig, &talk, "Quiet", "today at 10:00", &quiet);
        add(&client, "quiet", quiet).await.unwrap();
        set_clock(&rig, &at("09:59:59"));
        let is_over = |it: &Follower| find(it, "quiet").is_none().then_some(());
        client.until("the end of the other one", is_over).await;
        later::settle(&mut client).await;
        has_stopped("daily", BROUGHT_BACK)(&client).unwrap();
        assert!(!is_archived(&client, &talk).await);
    }
}

/// The user writes something while it's at work. It has nothing to say, but they go on there, so the session stays. That
/// says nothing about what repeats.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_writes_next_to_a_reminder_keeps_the_session() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    rig.hold("build");
    let build = call("run", json!({ "id": "build" }));
    let talk = with_a_reminder(&rig, &mut client, &[build, say(NOTHING)]).await;
    set_clock(&rig, &at("08:59:59"));
    rig.command("build").await;
    let mine = prompt("What's that?", &[say("A reminder.")]);
    client.prompt(&talk, "mine", &mine).await.unwrap();
    rig.release("build");
    assert_eq!(later::turn(&mut client, &talk, 2).await, "A reminder.");
    client
        .until("the reason", has_stopped("daily", BROUGHT_BACK))
        .await;
    later::settle(&mut client).await;
    assert!(!is_archived(&client, &talk).await);
}

/// The user lets what repeats go on, while the reminder is at work or after it has failed. After that, it has nothing to
/// say. They want something of that session again, so it stays.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_lets_something_go_on_keeps_the_session() {
    for fails in [false, true] {
        let rig = Rig::new();
        set_clock(&rig, &at("08:00:00"));
        rig.start_host_with(&[(RETRIES, "0")]);
        let mut client = follow(&rig).await;
        rig.hold("build");
        let nothing = match fails {
            true => refused(say(NOTHING)),
            false => say(NOTHING),
        };
        let build = call("run", json!({ "id": "build" }));
        let talk = with_a_reminder(&rig, &mut client, &[build, nothing]).await;
        set_clock(&rig, &at("08:59:59"));
        rig.command("build").await;
        let mut failed = None;
        if fails {
            rig.release("build");
            failed = Some(about(&ran(&mut client, "anna", 1).await).turn);
        }
        let goes_on = end(start(&mut rig.sepulkit(&["automation", "resume", "Daily"])));
        assert_eq!(goes_on.code, 0, "{goes_on:?}");
        match failed {
            Some(turn) => {
                let resume = json!({ "type": "chat/turnResume", "turnId": turn });
                act(&client, &talk.chat, resume).await;
            }
            None => rig.release("build"),
        }
        let is_over = |it: &Follower| find(it, "anna").is_none().then_some(());
        client.until("the end of the reminder", is_over).await;
        later::settle(&mut client).await;
        assert!(!is_archived(&client, &talk).await, "fails: {fails}");
        let daily = find(&client, "daily").unwrap();
        assert!(daily.definition.enabled && EntryExtra::of(daily).problem.is_none());
    }
}

/// The host dies before it has saved what that means for the automation. So the next one finds it out from the session.
#[tokio::test(flavor = "multi_thread")]
async fn the_next_host_knows_where_a_reminder_has_left_its_session() {
    let build = call("run", json!({ "id": "build" }));
    // One has something to say. The second one leaves a server, so its session only goes back once that has ended. And
    // the third one is still at work.
    let news = vec![build.clone(), say("Call Anna.")];
    let nothing = vec![build.clone(), left("server", "server"), say(NOTHING)];
    let at_work = vec![build, say(NOTHING)];
    for (steps, words, is_through) in [
        (news, BROUGHT_BACK, true),
        (nothing, ARCHIVED, true),
        (at_work, ARCHIVED, false),
    ] {
        let rig = Rig::new();
        set_clock(&rig, &at("08:00:00"));
        rig.start_host();
        let mut client = follow(&rig).await;
        rig.hold("build");
        rig.hold("server");
        let talk = with_a_reminder(&rig, &mut client, &steps).await;
        set_clock(&rig, &at("08:59:59"));
        rig.command("build").await;
        waits_for(&mut client, "anna", None).await;
        let file = rig.place.folder.join("automations.json");
        let before = fs::read(&file).unwrap();
        let is_over = |it: &Follower| find(it, "anna").is_none().then_some(());
        if is_through {
            rig.release("build");
            client.until("the end of the reminder", is_over).await;
        }
        drop(client);
        rig.kill_host();
        fs::write(&file, before).unwrap();

        rig.start_host();
        let mut client = follow(&rig).await;
        client.until("its end in the next host", is_over).await;
        client
            .until("the reason", has_stopped("daily", words))
            .await;
        eventually("where it stays", || async {
            (is_archived(&client, &talk).await == (words == ARCHIVED)).then_some(())
        })
        .await;
        set_clock(&rig, &at("11:59:59"));
        later::settle(&mut client).await;
        has_stopped("daily", words)(&client).unwrap();
    }
}

/// It's from another program, and was archived there. That doesn't change if the host starts again. Once another agent
/// writes something there, the session is in the list again. But only the user can say that they want the rest, too.
#[tokio::test(flavor = "multi_thread")]
async fn what_repeats_stops_with_a_session_that_another_program_has_archived() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.set(&json!({ imports::ONLY_WHEN_OPENED: false }));
    let mut log = imports::new_log(&copilot, &rig, 1);
    log.prompt("Read it");
    log.reply("It's long.");
    let app = copilot.database();
    let change = |change: &str| app.execute_batch(change).unwrap();
    change(&format!(
        "INSERT INTO sessions VALUES ('{}', 'From the app', NULL)",
        log.id
    ));
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let talk = imports::talk_of(&log);
    let hourly = define_in(&rig, &talk, "Hourly", "every hour", "Hourly");
    add(&client, "hourly", hourly).await.unwrap();
    change("UPDATE sessions SET archived_at = '2026-12-30T00:00:00Z'");
    client.import(true).await;
    set_clock(&rig, &at("08:59:59"));
    let is_archived = has_stopped("hourly", ARCHIVED);
    client.until("the reason", &is_archived).await;

    drop(client);
    rig.kill_host();
    rig.start_host();
    let mut client = follow(&rig).await;
    later::settle(&mut client).await;
    is_archived(&client).unwrap();
    assert_eq!(find(&client, "hourly").unwrap().runs.len(), 1);

    let other = client.new_session(&rig).await;
    let mut writes = rig.sepulkit(&["prompt", talk.name(), "--no-wait", "Look here"]);
    writes.env(AGENT_MARK, "1").env(SESSION_MARK, other.name());
    let done = end(start(&mut writes));
    assert_eq!(done.code, 0, "{done:?}");
    let is_brought_back = has_stopped("hourly", BROUGHT_BACK);
    client.until("another reason", is_brought_back).await;
}

/// The disk is in trouble when the user archives a session. They hear that, and nothing has changed, neither for the
/// session nor for what repeats there.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_cannot_archive_a_session_hears_of_it() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    let daily = define_in(&rig, &talk, "Daily", "every day at 12:00", "Daily");
    add(&client, "daily", daily).await.unwrap();
    // Somebody else is writing into its file, and doesn't come to an end.
    let file = rusqlite::Connection::open(rig.file_of(&talk)).unwrap();
    file.execute_batch("BEGIN IMMEDIATE").unwrap();
    let archive = json!({ "type": "session/isArchivedChanged", "isArchived": true });
    let archive: StateAction = serde_json::from_value(archive).unwrap();
    let refused = client.client.dispatch(&talk.session, &archive).await;
    let refused = refused.unwrap_err().to_string();
    assert!(refused.contains("This can't be saved"), "{refused}");
    drop(file);
    let summary = summary_of(&client, &talk).await;
    assert!(!is(&summary, SessionStatus::IsArchived));
    super::later::settle(&mut client).await;
    assert!(find(&client, "daily").unwrap().definition.enabled);
}
