//! The user has put a session into the archive where something repeats. That starts again as soon as they
//! say so, and not because anything else goes on there.

use super::{later::left, *};
use crate::{copilot::Copilot, imports};

const BROUGHT_BACK: &str = "You had archived its session. A reminder has brought that back";

/// Whether this one has stopped, and says so with these words.
fn has_stopped(id: &'static str, words: &'static str) -> impl Fn(&Follower) -> Option<()> {
    move |it| {
        let it = find(it, id)?;
        let problem = EntryExtra::of(it).problem?;
        (problem.starts_with(words) && !it.definition.enabled).then_some(())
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
        let fails = Step {
            fail: 1,
            error: Some(script::Failure::Rejected("No, thanks.".into())),
            ..say(NOTHING)
        };
        let talk = with_a_reminder(&rig, &mut client, &[fails]).await;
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

/// The host dies before it has saved what that means for the automation. So the next one finds it out from the session.
#[tokio::test(flavor = "multi_thread")]
async fn the_next_host_knows_where_a_reminder_has_left_its_session() {
    let build = call("run", json!({ "id": "build" }));
    // One has something to say. The other one leaves a server, so its session only goes back once that has ended.
    let news = vec![build.clone(), say("Call Anna.")];
    let nothing = vec![build, left("server", "server"), say(NOTHING)];
    for (steps, words) in [(news, BROUGHT_BACK), (nothing, ARCHIVED)] {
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
        rig.release("build");
        let is_over = |it: &Follower| find(it, "anna").is_none().then_some(());
        client.until("the end of the reminder", is_over).await;
        drop(client);
        rig.kill_host();
        fs::write(&file, before).unwrap();

        rig.start_host();
        let mut client = follow(&rig).await;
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

/// It's from another program, and was archived there. That doesn't change if the host starts again.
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
}
