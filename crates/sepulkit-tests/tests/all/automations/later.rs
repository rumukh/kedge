//! What happens in the session of a run besides its first turn: something in the background ends, other
//! work goes on next to it, the user puts something away or changes what waits, or the session is gone.

use sepulkit_tests::BLOCKS;

use super::*;
use crate::rig::wait_until;

/// What the model gets for a reply, unless a step says something else.
const REPLY: u64 = 20_000_000;

pub fn left(id: &str, kind: &str) -> Step {
    call("run", json!({ "id": id, "background": kind }))
}

/// What has come of a run, and how many replies it has cost.
pub fn result(run: &AutomationRunSummary) -> (String, u64) {
    let about = about(run);
    (about.said, about.cost.map_or(0, |cost| cost.nanos / REPLY))
}

pub fn is_result(run: &AutomationRunSummary, said: &str, replies: u64) {
    assert_eq!(result(run), (said.into(), replies), "{run:?}");
}

pub fn is_at_limit(run: &AutomationRunSummary) {
    match &run.lifecycle {
        AutomationRunLifecycle::Failed(it) => assert_eq!(it.error.error_type, "limit"),
        _ => panic!("{run:?}"),
    }
}

/// The text of this turn, once it's complete. The first one has number 1.
pub async fn turn(client: &mut Follower, talk: &Talk, number: usize) -> String {
    let there = |it: &Follower| {
        let turn = it.chat(talk).turns.get(number - 1)?;
        is_complete(turn).then(|| text(turn))
    };
    client.until(&format!("turn {number}"), there).await
}

/// By now, whatever mustn't happen would have happened. That's longer than the agent and the notices wait.
///
/// The host has to answer each time. So if the computer stands still for a while, that's only one of these steps, and
/// there's still enough time for what a test expects after this.
pub async fn settle(client: &mut Follower) {
    for _ in 0..40 {
        sleep(Duration::from_millis(100)).await;
        client.list().await;
    }
    client.until("anything", |_| Some(())).await;
}

/// How many things go on in the background of this session.
fn running(client: &Follower, talk: &Talk) -> usize {
    let background = client.extra(talk).background;
    background.iter().filter(|it| it.ended.is_none()).count()
}

/// The user has something going on in the same session. Its end wakes the agent, too, but what that does
/// then has nothing to do with the run. It doesn't matter whether that one works or waits at the moment.
#[tokio::test(flavor = "multi_thread")]
async fn the_users_own_work_is_not_about_a_run() {
    for waits in [false, true] {
        let rig = Rig::new();
        set_clock(&rig, &at("08:00:00"));
        rig.start_host();
        let mut client = follow(&rig).await;
        let talk = client.new_session(&rig).await;
        rig.hold("mine");
        client.ask(&talk, &leaves("mine", [say("It runs.")])).await;
        rig.hold("tests");
        rig.hold("reply");
        let answer = Step {
            held: Some("reply".into()),
            ..say("I'm testing.")
        };
        let mut steps = vec![answer, say("Yours is through."), say("All are green.")];
        if waits {
            steps.insert(0, left("tests", "task"));
        }
        let run = define_in(&rig, &talk, "Run", "every hour", &prompt("Run", &steps));
        add(&client, "run", run).await.unwrap();
        let before = rig.requests().len() + usize::from(waits);
        set_clock(&rig, &at("08:59:59"));
        eventually("the reply of the run", || async {
            (rig.requests().len() > before).then_some(())
        })
        .await;
        // It has ended long before the run is done with its turn, so the next one begins at once.
        rig.release("mine");
        settle(&mut client).await;
        rig.release("reply");
        assert_eq!(turn(&mut client, &talk, 3).await, "Yours is through.");
        if waits {
            settle(&mut client).await;
            let run = &find(&client, "run").unwrap().runs[0];
            assert!(!is_over(run) && about(run).waits == Some(Waits::Command));
            assert_eq!(result(run).1, 2);
            rig.release("tests");
            is_result(&ran(&mut client, "run", 1).await, "All are green.", 3);
        } else {
            is_result(&ran(&mut client, "run", 1).await, "I'm testing.", 1);
        }
    }
}

/// The run was over, and its agent works for the user again.
#[tokio::test(flavor = "multi_thread")]
async fn the_next_host_also_knows_whose_work_goes_on() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    rig.hold("mine");
    client.ask(&talk, &leaves("mine", [say("It runs.")])).await;
    let command = |id: &str| call("run", json!({ "id": id }));
    let steps = [
        say("Two new issues."),
        command("first"),
        command("second"),
        say("Yours is through."),
    ];
    let look = define_in(&rig, &talk, "Issues", "every hour", &prompt("Look", &steps));
    add(&client, "issues", look).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    is_result(&ran(&mut client, "issues", 1).await, "Two new issues.", 1);
    rig.hold("first");
    rig.hold("second");
    rig.release("mine");
    rig.command("first").await;
    rig.kill_host();
    rig.start_host();
    let mut client = follow(&rig).await;
    client.open(&talk, None).await;
    rig.command("second").await;
    settle(&mut client).await;
    is_result(&ran(&mut client, "issues", 1).await, "Two new issues.", 1);
    rig.release("second");
    assert_eq!(turn(&mut client, &talk, 3).await, "Yours is through.");
    settle(&mut client).await;
    is_result(&ran(&mut client, "issues", 1).await, "Two new issues.", 1);
}

/// Two automations work in the same session, and the second one comes while the first one waits.
#[tokio::test(flavor = "multi_thread")]
async fn two_runs_in_one_session_do_not_mix() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    rig.hold("tests");
    let tests = leaves("tests", [say("I'm testing.")]);
    let first = define_in(&rig, &talk, "First", "every day at 9:00", &tests);
    add(&client, "first", first).await.unwrap();
    // The scripted model goes by the last prompt, so this has the answer for both.
    let other = prompt("Other", &[say("Nothing new."), say("They're green.")]);
    let second = define_in(&rig, &talk, "Second", "every day at 9:10", &other);
    add(&client, "second", second).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    waits_for(&mut client, "first", Some(Waits::Command)).await;
    set_clock(&rig, &at("09:09:59"));
    ran(&mut client, "second", 1).await;
    rig.release("tests");
    assert_eq!(turn(&mut client, &talk, 3).await, "They're green.");
    settle(&mut client).await;
    is_result(&ran(&mut client, "first", 1).await, "They're green.", 3);
    is_result(&ran(&mut client, "second", 1).await, "Nothing new.", 1);
}

/// It has reached its limit with its last answer, and two of its commands still go on. Otherwise, the end
/// of each of them would cost another reply.
#[tokio::test(flavor = "multi_thread")]
async fn a_limit_also_counts_while_a_run_waits() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let expensive = Step {
        credits: 1,
        ..say("They run.")
    };
    let steps = [
        left("build", "task"),
        left("tests", "task"),
        expensive,
        say("Both are through."),
    ];
    let mut definition = define(&rig, "Much", "every hour", &prompt("Much", &steps));
    extra(&mut definition, |it| it.limit = Some(1));
    add(&client, "much", definition.clone()).await.unwrap();
    rig.hold("build");
    rig.hold("tests");
    set_clock(&rig, &at("08:59:59"));
    waits_for(&mut client, "much", Some(Waits::Command)).await;
    settle(&mut client).await;
    rig.release("build");
    let run = ran(&mut client, "much", 1).await;
    is_at_limit(&run);
    rig.release("tests");
    settle(&mut client).await;
    assert_eq!(rig.requests().len(), 3);
    let talk = talk_of(&run);
    client.open(&talk, None).await;
    assert_eq!(client.chat(&talk).turns.len(), 2);

    // With a higher one, it goes on with everything that has happened since then.
    extra(&mut definition, |it| it.limit = Some(2));
    let higher = AutomationDefinitionPatch {
        meta: definition.meta,
        ..Default::default()
    };
    update(&client, "much", higher).await.unwrap();
    let run = ran(&mut client, "much", 1).await;
    is_result(&run, "Both are through.", 53);
    assert_eq!(client.chat(&talk).turns.len(), 2);
}

/// What only runs once is over then, and goes out of the way. But as long as something of it can wake its
/// agent, somebody counts what that costs. And the session stays, because the archive would end that.
#[tokio::test(flavor = "multi_thread")]
async fn whatever_a_run_has_left_still_belongs_to_it() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host_with(&[(SILENCE, "500")]);
    let mut client = follow(&rig).await;
    rig.hold("build");
    rig.hold("again");
    let steps = [
        say("It builds."),
        say(NOTHING),
        call("run", json!({ "id": "again" })),
        say("The build has failed."),
    ];
    let once = define(&rig, "Once", "today at 9:00", &leaves("build", steps));
    add(&client, "once", once).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    let begun = |it: &Follower| {
        Some(talk_of(
            find(it, "once")?
                .runs
                .first()
                .filter(|it| it.primary_session.is_some())?,
        ))
    };
    let talk = client.until("its session", begun).await;
    client.open(&talk, None).await;
    assert_eq!(turn(&mut client, &talk, 2).await, NOTHING);
    let is_gone = |it: &Follower| find(it, "once").is_none().then_some(());
    client.until("the end of the automation", is_gone).await;
    settle(&mut client).await;
    assert_eq!(running(&client, &talk), 1, "somebody has stopped the build");
    let shown = summary_of(&client, &talk).await;
    assert!(is(&shown, SessionStatus::IsRead) && !is(&shown, SessionStatus::IsArchived));
    has_result(&client, &talk, Some((RunEnd::Completed, NOTHING))).await;
    let cost = |rig: &Rig| saved(rig, "once").map(|it| it["runs"][0]["cost"].as_u64().unwrap());
    assert_eq!(cost(&rig), Some(3 * REPLY));

    // Now it has something to say.
    rig.release("build");
    rig.command("again").await;
    eventually("the cost of its next reply", || async {
        (cost(&rig) == Some(4 * REPLY)).then_some(())
    })
    .await;
    has_result(&client, &talk, None).await;
    rig.release("again");
    assert_eq!(turn(&mut client, &talk, 3).await, "The build has failed.");
    eventually("the end of all of it", || async {
        saved(&rig, "once").is_none().then_some(())
    })
    .await;
    // Whoever comes now can only find it in the session.
    let said = "The build has failed.";
    has_result(&client, &talk, Some((RunEnd::Completed, said))).await;
    let shown = summary_of(&client, &talk).await;
    assert!(!is(&shown, SessionStatus::IsRead) && !is(&shown, SessionStatus::IsArchived));
}

/// Old runs go out of the way, and those with nothing to report do so at once. But the archive ends whatever
/// goes on in a session, and a server is meant to stay.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_outlives_the_run_that_has_started_it() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let mut talks = Vec::new();
    for (id, says) in [("quiet", NOTHING), ("loud", "It runs.")] {
        rig.hold(id);
        let start = prompt(id, &[left(id, "server"), say(says)]);
        let start = define(&rig, id, "every hour", &start);
        add(&client, id, start).await.unwrap();
    }
    set_clock(&rig, &at("08:59:59"));
    for id in ["quiet", "loud"] {
        let talk = talk_of(&ran(&mut client, id, 1).await);
        client.open(&talk, None).await;
        let seen = json!({ "type": "session/isReadChanged", "isRead": true });
        act(&client, &talk.session, seen).await;
        talks.push(talk);
    }
    set_clock(&rig, &at("09:59:59"));
    ran(&mut client, "quiet", 2).await;
    ran(&mut client, "loud", 2).await;
    settle(&mut client).await;
    for talk in &talks {
        assert_eq!(running(&client, talk), 1, "somebody has stopped the server");
        let stop = json!({ "channel": talk.chat });
        let stop = client
            .client
            .request::<serde_json::Value>(STOP_BACKGROUND, stop);
        stop.await.unwrap();
        // Nobody needs the session any more once it has ended.
        eventually("the archive", || async {
            let shown = summary_of(&client, talk).await;
            is(&shown, SessionStatus::IsArchived).then_some(())
        })
        .await;
    }
}

/// Its prompt waits behind a turn of the user. They click on "Send it before the next step instead", or
/// change it. It's still a run after that, with everything that belongs to one.
#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_run_stays_one_whatever_the_user_changes() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    for (id, is_changed) in [("sent", false), ("changed", true)] {
        let talk = client.new_session(&rig).await;
        let look = prompt("Look", &[say("Two new issues.")]);
        let look = define_in(&rig, &talk, id, "every hour", &look);
        add(&client, id, look).await.unwrap();
        rig.hold(id);
        let build = prompt(
            "Build it",
            &[call("run", json!({ "id": id })), say("Built.")],
        );
        client.prompt(&talk, id, &build).await.unwrap();
        rig.command(id).await;
        let time = if is_changed { "09:59:59" } else { "08:59:59" };
        set_clock(&rig, &at(time));
        waits_for(&mut client, id, Some(Waits::Turn)).await;
        let there = |it: &Follower| it.chat(&talk).queued_messages.as_ref()?.first().cloned();
        let waiting = client.until("the prompt", there).await;
        let mut message = serde_json::to_value(&waiting.message).unwrap();
        let mut kind = "steering";
        if is_changed {
            let better = prompt("Look again", &[say("Three new issues.")]);
            message = json!({ "text": better, "origin": { "kind": "user" } });
            kind = "queued";
        }
        let change = json!({
            "type": "chat/pendingMessageSet", "kind": kind, "id": waiting.id, "message": message,
        });
        act(&client, &talk.chat, change).await;
        rig.release(id);
        let run = ran(&mut client, id, 1).await;
        let said = ["Two new issues.", "Three new issues."][usize::from(is_changed)];
        is_result(&run, said, 1);
        let turn = client.chat(&talk).turns.last().unwrap();
        assert_eq!(turn.message.origin.kind, MessageKind::Automation);
        let sender: MessageExtra = from_meta(turn.message.meta.as_ref()).unwrap();
        assert_eq!(sender.sender, id);
    }
}

/// It already waits behind the agent's turn when the user puts the session away. A moment earlier, it would
/// have brought it back.
#[tokio::test(flavor = "multi_thread")]
async fn a_reminder_that_waits_brings_its_session_back_from_the_archive() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let mut phone = phone(&rig).await;
    let talk = client.new_session(&rig).await;
    let remind = prompt("Remind", &[say("Call Anna.")]);
    let remind = define_in(&rig, &talk, "Anna", "at 9:00", &remind);
    add(&client, "anna", remind).await.unwrap();
    rig.hold("build");
    let build = call("run", json!({ "id": "build" }));
    let build = prompt("Build it", &[build, say("Built.")]);
    client.prompt(&talk, "build", &build).await.unwrap();
    rig.command("build").await;
    set_clock(&rig, &at("08:59:59"));
    waits_for(&mut client, "anna", Some(Waits::Turn)).await;
    archive(&client, &talk).await;
    rig.release("build");
    until_needed(&mut phone, &[(NeedKind::Done, "Call Anna.")]).await;
    let shown = summary_of(&client, &talk).await;
    assert!(!is(&shown, SessionStatus::IsArchived));
}

/// The user deletes the session, and doesn't know that a reminder was waiting there. So a new one tells them, and
/// the reminder can still come there.
#[tokio::test(flavor = "multi_thread")]
async fn a_reminder_whose_session_is_gone_says_so() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let mut phone = phone(&rig).await;
    let talk = client.new_session(&rig).await;
    let remind = prompt("Anna", &[say("Call Anna.")]);
    let remind = define_in(&rig, &talk, "Anna", "at 9:00", &remind);
    add(&client, "anna", remind).await.unwrap();
    rig.hold("build");
    let build = prompt("Build it", &[call("block", json!({ "hold": "build" }))]);
    client.prompt(&talk, "build", &build).await.unwrap();
    wait_until("the build", || rig.place.folder.join(BLOCKS).exists());
    set_clock(&rig, &at("08:59:59"));
    waits_for(&mut client, "anna", Some(Waits::Turn)).await;
    let deleted = tokio::spawn({
        let (client, delete) = (client.client.clone(), json!({ "channel": talk.session }));
        async move {
            client
                .request::<serde_json::Value>("disposeSession", delete)
                .await
        }
    });
    // Its agent doesn't stop at once. Meanwhile, the automation asks every few seconds how its run is.
    tokio::time::sleep(Duration::from_secs(4)).await;
    rig.release("build");
    deleted.await.unwrap().unwrap();
    let problem = "The session where this should have gone on was deleted.";
    until_needed(&mut phone, &[(NeedKind::Failed, problem)]).await;
    let run = ran(&mut client, "anna", 1).await;
    let known = EntryExtra::of(find(&client, "anna").unwrap()).problem;
    assert_eq!(known.as_deref(), Some(problem));
    let new = talk_of(&run);
    let session = summary_of(&client, &new).await;
    assert_eq!(session.title, "Anna");
    // That's where the agent has worked before.
    let folder = Some(vec![files::uri(&rig.project())]);
    assert_eq!(session.working_directories, folder);

    let count = rig.requests().len();
    let resume = json!({ "type": "chat/turnResume", "turnId": about(&run).turn });
    act(&client, &new.chat, resume).await;
    let is_gone = |it: &Follower| find(it, "anna").is_none().then_some(());
    client.until("the reminder", is_gone).await;
    until_needed(&mut phone, &[(NeedKind::Done, "Call Anna.")]).await;
    assert_eq!(
        (client.list().await.len(), rig.requests().len()),
        (1, count + 1)
    );
}

/// An automation looks again and again in a session that the user hasn't read yet. The phone has rung for what's
/// there, and doesn't ring for "nothing to report".
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_does_not_ring_for_nothing() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let mut phone = phone(&rig).await;
    let talk = client.new_session(&rig).await;
    let work = prompt("Work", &[say("All done.")]);
    client.ask(&talk, &work).await;
    let done = until_needed(&mut phone, &[(NeedKind::Done, "All done.")]).await;
    let look = prompt("Look", &[say(NOTHING)]);
    let look = define_in(&rig, &talk, "Looks", "every hour", &look);
    add(&client, "looks", look).await.unwrap();
    for (time, count) in [("08:59:59", 1), ("09:59:59", 2)] {
        if count == 2 {
            // The next host knows that, too.
            rig.kill_host();
        }
        set_clock(&rig, &at(time));
        if count == 2 {
            rig.start_host();
            (client, phone) = (follow(&rig).await, self::phone(&rig).await);
        }
        ran(&mut client, "looks", count).await;
        settle(&mut phone).await;
        let all = said(&phone).into_iter().filter(|it| it.is_complete);
        let rings = all
            .flat_map(|it| it.needs)
            .filter(|need| need.id != done[0].id);
        assert_eq!(rings.collect::<Vec<_>>(), [], "at {time}");
        assert_eq!(said(&phone).pop().unwrap().needs, done);
    }
    client.open(&talk, None).await;
    let seen = json!({ "type": "session/isReadChanged", "isRead": true });
    act(&client, &talk.session, seen).await;
    until_needed(&mut phone, &[]).await;

    // This agent has only set up something else in its session.
    rig.hold("reply");
    let nothing = Step {
        held: Some("reply".into()),
        ..say(NOTHING)
    };
    let look = define(&rig, "New", "every hour", &prompt("New", &[nothing]));
    add(&client, "new", look).await.unwrap();
    set_clock(&rig, &at("10:59:59"));
    waits_for(&mut client, "new", None).await;
    let begun = |it: &Follower| find(it, "new")?.runs.first()?.primary_session.clone();
    let session = client.until("its session", begun).await;
    let new = AutomationCreateRequestedAction {
        resource: format!("{AUTOMATION}later"),
        definition: define(&rig, "Later", "tomorrow at 9:00", "Look again"),
    };
    let later = ChangeAutomation {
        channel: AUTOMATIONS.into(),
        action: StateAction::AutomationCreateRequested(Box::new(new)),
        session: Some(session),
        work: None,
        call: None,
    };
    let added = client
        .client
        .request::<ChangedAutomation>(CHANGE_AUTOMATION, later);
    added.await.unwrap();
    rig.release("reply");
    ran(&mut client, "new", 1).await;
    settle(&mut phone).await;
    assert_eq!(said(&phone).pop().unwrap().needs, []);
}

/// For a day, nobody could read the session. The user reads that on the page, and lets it go on. By then, the
/// session is fine, and its prompt is still where it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_was_given_up_still_has_its_prompt() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    let milk = define_in(
        &rig,
        &talk,
        "Milk",
        "at 9:00",
        &prompt("Say it", &[say("Buy milk.")]),
    );
    add(&client, "milk", milk).await.unwrap();
    rig.hold("build");
    let build = call("run", json!({ "id": "build" }));
    let build = prompt("Build it", &[build, say("It's lost.")]);
    client.prompt(&talk, "build", &build).await.unwrap();
    rig.command("build").await;
    set_clock(&rig, &at("08:59:59"));
    waits_for(&mut client, "milk", Some(Waits::Turn)).await;
    rig.kill_host();

    let file = rig.block_file_of(&talk);
    rig.start_host();
    let mut client = follow(&rig).await;
    waits_for(&mut client, "milk", Some(Waits::Trouble)).await;
    set_clock(&rig, &on(5, "10:00:00"));
    let problem = |it: &Follower| EntryExtra::of(find(it, "milk")?).problem;
    client.until("the problem", problem).await;
    drop(file);

    let goes_on = AutomationDefinitionPatch {
        enabled: Some(true),
        ..Default::default()
    };
    // This opens the session, and that goes on by itself. So on a busy computer, the reminder may be over before
    // anybody hears of this.
    if let Err(late) = update(&client, "milk", goes_on).await {
        assert!(late.to_string().contains("isn't there any more"), "{late}");
    }
    let is_gone = |it: &Follower| find(it, "milk").is_none().then_some(());
    client.until("the end of the reminder", is_gone).await;
    client.open(&talk, None).await;
    assert_eq!(turn(&mut client, &talk, 1).await, "It's lost.");
    assert_eq!(turn(&mut client, &talk, 2).await, "Buy milk.");
    settle(&mut client).await;
    assert_eq!(client.chat(&talk).turns.len(), 2);
}

/// It goes on by itself in its second turn, too, also if another host does that.
#[tokio::test(flavor = "multi_thread")]
async fn an_outage_after_it_was_woken_is_like_any_other() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host_with(&[(RETRIES, "0")]);
    let mut client = follow(&rig).await;
    rig.hold("tests");
    let broken = Step {
        fail: 1,
        error: Some(script::Failure::Connection),
        ..say("All are green.")
    };
    let tests = leaves("tests", [say("I'm testing."), broken]);
    let tests = define(&rig, "Tests", "every hour", &tests);
    add(&client, "tests", tests).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    waits_for(&mut client, "tests", Some(Waits::Command)).await;
    rig.release("tests");
    waits_for(&mut client, "tests", Some(Waits::Trouble)).await;
    rig.kill_host();
    rig.start_host_with(&[(RETRIES, "0")]);
    let mut client = follow(&rig).await;
    set_clock(&rig, &at("09:15:00"));
    is_result(&ran(&mut client, "tests", 1).await, "All are green.", 3);
}

/// Its command ends with the rights of the laptop, and nothing starts after that.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_waits_ends_with_the_rights_of_its_device() {
    let (server, line) = pair::server().await;
    set_clock(&server, &at("08:00:00"));
    server.start_host();
    let pair = Pair::between(server, line, Rights::Full).await;
    let server = &pair.server;
    let (mut owner, laptop) = (follow(server).await, pair.client().await);
    server.hold("tests");
    let tests = leaves("tests", [say("I'm testing."), say("All are green.")]);
    let tests = define(server, "Theirs", "every hour", &tests);
    add(&laptop, "theirs", tests).await.unwrap();
    set_clock(server, &at("08:59:59"));
    waits_for(&mut owner, "theirs", Some(Waits::Command)).await;
    let id = pair.laptop_id();
    let ended = as_json(&mut server.sepulkit(&["devices", "revoke", id.as_str()]));
    let ended = ended["ended"].to_string();
    assert!(ended.contains("Theirs"), "{ended}");
    let run = ran(&mut owner, "theirs", 1).await;
    assert!(matches!(
        run.lifecycle,
        AutomationRunLifecycle::Cancelled(_)
    ));
    settle(&mut owner).await;
    let entry = find(&owner, "theirs").unwrap();
    assert!(!entry.definition.enabled && EntryExtra::of(entry).problem.is_some());
    let talk = talk_of(&run);
    owner.open(&talk, None).await;
    assert_eq!(owner.chat(&talk).turns.len(), 1);
}

/// Both wait behind a turn of the user, and then they put the session away and stop that turn. A reminder comes
/// all the same. What repeats has nowhere to go any more, and says so. And nothing of the user starts with it.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_puts_a_session_away_still_gets_their_reminders() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    let remind = prompt("Remind", &[say("Call Anna.")]);
    let remind = define_in(&rig, &talk, "Anna", "at 9:00", &remind);
    add(&client, "anna", remind).await.unwrap();
    let news = prompt("News", &[say("Nothing new.")]);
    let news = define_in(&rig, &talk, "News", "every day at 9:00", &news);
    add(&client, "news", news).await.unwrap();
    rig.hold("build");
    let build = prompt("Build it", &[call("run", json!({ "id": "build" }))]);
    client.prompt(&talk, "build", &build).await.unwrap();
    rig.command("build").await;
    set_clock(&rig, &at("08:59:59"));
    waits_for(&mut client, "anna", Some(Waits::Turn)).await;
    waits_for(&mut client, "news", Some(Waits::Turn)).await;
    let next = prompt("And then", &[say("Never.")]);
    client.prompt(&talk, "next", &next).await.unwrap();
    archive(&client, &talk).await;
    let news = |it: &Follower| {
        let entry = find(it, "news")?;
        let problem = EntryExtra::of(entry).problem;
        problem.filter(|_| !entry.definition.enabled)
    };
    let why = client.until("the end of the news", news).await;
    assert_eq!(why, ARCHIVED);
    let is_archived = async |client: &Follower| {
        let shown = summary_of(client, &talk).await;
        is(&shown, SessionStatus::IsArchived)
    };
    assert!(is_archived(&client).await);

    client.stop(&talk, "build").await.unwrap();
    assert_eq!(turn(&mut client, &talk, 2).await, "Call Anna.");
    settle(&mut client).await;
    assert!(!is_archived(&client).await);
    let chat = client.chat(&talk);
    assert_eq!(chat.turns.len(), 2);
    let waiting = chat.queued_messages.iter().flatten();
    assert_eq!(waiting.map(|it| &*it.id).collect::<Vec<_>>(), ["next"]);
    // The user hasn't said that they want it back.
    let why = news(&client).unwrap();
    assert!(why.starts_with("You had archived its session."), "{why}");
}

/// The user archives the session where something repeats. They see at once that it stops, and it comes back with
/// the session.
#[tokio::test(flavor = "multi_thread")]
async fn what_repeats_follows_its_session_into_the_archive() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    let look = prompt("Look", &[say("Nothing new.")]);
    let look = define_in(&rig, &talk, "Look", "every day at 9:00", &look);
    add(&client, "look", look).await.unwrap();
    let problem = |it: &Follower| EntryExtra::of(find(it, "look")?).problem;
    archive(&client, &talk).await;
    client.until("the end of it", problem).await;
    let goes_on = AutomationDefinitionPatch {
        enabled: Some(true),
        ..Default::default()
    };
    let refused = update(&client, "look", goes_on).await.unwrap_err();
    let expected = "Its session is archived. Take it out of the archive first.";
    assert!(refused.to_string().contains(expected), "{refused}");
    let back = json!({ "type": "session/isArchivedChanged", "isArchived": false });
    act(&client, &talk.session, back).await;
    let is_on = |it: &Follower| {
        let entry = find(it, "look")?;
        (entry.definition.enabled && problem(it).is_none()).then_some(())
    };
    client.until("it goes on", is_on).await;
    set_clock(&rig, &at("08:59:59"));
    is_result(&ran(&mut client, "look", 1).await, "Nothing new.", 1);
}

/// It has reached its limit, and its build still goes on. After that, nothing of it comes by itself, so nobody has
/// to remember it for that. With a higher limit, it goes on, also if the user has stopped the build by then.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_at_its_limit_waits_for_nothing() {
    for stops in [false, true] {
        let rig = Rig::new();
        set_clock(&rig, &at("08:00:00"));
        rig.start_host();
        let mut client = follow(&rig).await;
        rig.hold("build");
        let much = Step {
            credits: 1,
            ..left("build", "task")
        };
        let build = prompt("Build", &[much, say("It's fine.")]);
        let mut build = define(&rig, "Build", "every day at 9:00", &build);
        extra(&mut build, |it| it.limit = Some(1));
        add(&client, "build", build.clone()).await.unwrap();
        set_clock(&rig, &at("08:59:59"));
        let run = ran(&mut client, "build", 1).await;
        is_at_limit(&run);
        let talk = talk_of(&run);
        client.open(&talk, None).await;
        if stops {
            let stop = json!({ "channel": talk.chat });
            let stopped = client
                .client
                .request::<serde_json::Value>(STOP_BACKGROUND, stop);
            stopped.await.unwrap();
        } else {
            rig.release("build");
        }
        settle(&mut client).await;
        assert_eq!(running(&client, &talk), 0);
        assert_eq!(
            (rig.requests().len(), client.chat(&talk).turns.len()),
            (1, 1)
        );
        let saved = saved(&rig, "build").unwrap()["runs"][0].take();
        assert_eq!(saved.get("leaves"), None, "{saved}");

        extra(&mut build, |it| it.limit = None);
        let higher = AutomationDefinitionPatch {
            meta: build.meta,
            ..Default::default()
        };
        update(&client, "build", higher).await.unwrap();
        let run = ran(&mut client, "build", 1).await;
        is_result(&run, "It's fine.", 50 + 1);
    }
}

/// It waits for its tests, and has used up more by now than the user wants to give for it. So nobody asks the
/// model once they're through.
#[tokio::test(flavor = "multi_thread")]
async fn a_lower_limit_counts_at_once() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    rig.hold("tests");
    let much = Step {
        credits: 1,
        ..say("I'm testing.")
    };
    let tests = leaves("tests", [much, say("Never.")]);
    let mut tests = define(&rig, "Tests", "every day at 9:00", &tests);
    add(&client, "tests", tests.clone()).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    waits_for(&mut client, "tests", Some(Waits::Command)).await;
    extra(&mut tests, |it| it.limit = Some(1));
    let lower = AutomationDefinitionPatch {
        meta: tests.meta,
        ..Default::default()
    };
    update(&client, "tests", lower).await.unwrap();
    rig.release("tests");
    is_at_limit(&ran(&mut client, "tests", 1).await);
    assert_eq!(rig.requests().len(), 2);
}

/// Its last reply is about to use up the limit of a credit, and its automation can't save that. Returns
/// what's in the way.
async fn uncounted_work(rig: &Rig) -> (Follower, PathBuf) {
    set_clock(rig, &at("08:00:00"));
    rig.start_host();
    let client = follow(rig).await;
    let step = |id: &str, credits| Step {
        credits,
        ..call("run", json!({ "id": id }))
    };
    let work = prompt("Work", &[step("first", 0), step("much", 1), say("Never.")]);
    let mut work = define(rig, "Work", "every day at 9:00", &work);
    extra(&mut work, |it| it.limit = Some(1));
    add(&client, "work", work).await.unwrap();
    rig.hold("first");
    rig.hold("much");
    set_clock(rig, &at("08:59:59"));
    rig.command("first").await;
    eventually("the cost of its first reply", || async {
        let cost = saved(rig, "work")?["runs"][0]["cost"].as_u64();
        cost.filter(|cost| *cost > 0)
    })
    .await;
    let in_the_way = block_saving(rig).await;
    rig.release("first");
    rig.command("much").await;
    (client, in_the_way)
}

/// The host has died before it could save what the last reply has cost, but the session knows it. The next one may
/// open that before it has read the automations, or after that.
#[tokio::test(flavor = "multi_thread")]
async fn the_next_host_knows_what_the_last_reply_has_cost() {
    for is_session_first in [false, true] {
        let rig = Rig::new();
        let (_, in_the_way) = uncounted_work(&rig).await;
        rig.kill_host();
        fs::remove_dir(&in_the_way).unwrap();
        assert_eq!(saved(&rig, "work").unwrap()["runs"][0]["cost"], REPLY);
        let count = rig.requests().len();
        if is_session_first {
            let back = without_automations(&rig);
            rig.start_host();
            eventually("the session", || async {
                rig.log().contains("opened a session").then_some(())
            })
            .await;
            back();
        } else {
            rig.start_host();
        }
        let mut client = follow(&rig).await;
        is_at_limit(&ran(&mut client, "work", 1).await);
        assert_eq!(rig.requests().len(), count, "{is_session_first}");
        // Nobody has even tried, because it depends on the disk whether the model is asked then.
        assert!(!rig.log().contains("Resume("), "{is_session_first}");
    }
}

/// When the host starts, something blocks the session of a run. Nobody waits for that very long, and until then, the
/// limits of all others count as they were saved.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_is_blocked_lifts_no_limit() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host_with(&[(SILENCE, "500")]);
    let mut client = follow(&rig).await;
    rig.hold("tests");
    rig.hold("build");
    let hangs = Step {
        credits: 1,
        ..say("They hang.")
    };
    let steps = [say("I'm testing."), hangs, say("They're green.")];
    let mut tests = define(&rig, "Tests", "every day at 9:00", &leaves("tests", steps));
    extra(&mut tests, |it| it.limit = Some(1));
    add(&client, "tests", tests).await.unwrap();
    let build = prompt(
        "Build",
        &[call("run", json!({ "id": "build" })), say("Lost.")],
    );
    let build = define(&rig, "Build", "every day at 9:00", &build);
    add(&client, "build", build).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    let run = ran(&mut client, "tests", 1).await;
    assert_eq!(about(&run).said, "They hang.");
    rig.command("build").await;
    let count = rig.requests().len();
    let session = |it: &Follower| {
        let run = find(it, "build")?.runs.first()?;
        run.primary_session.is_some().then(|| talk_of(run))
    };
    let talk = client.until("the session of the build", session).await;
    rig.kill_host();

    let blocked = rig.block_file_of(&talk);
    rig.start_host();
    let mut client = follow(&rig).await;
    let is_at_limit = |it: &Follower| {
        let run = &find(it, "tests")?.runs[0];
        matches!(run.lifecycle, AutomationRunLifecycle::Failed(_)).then_some(())
    };
    client.until("the failure at the limit", is_at_limit).await;
    assert_eq!(rig.requests().len(), count);
    drop(blocked);
    assert_eq!(about(&ran(&mut client, "build", 1).await).said, "Lost.");
}

/// The automation still can't save what the last reply has cost. So the session has to know that the limit is
/// reached, also if the user wants to go on there.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_resumes_a_run_whose_costs_are_not_saved_yet() {
    let rig = Rig::new();
    let (mut client, in_the_way) = uncounted_work(&rig).await;
    let has_begun = |it: &Follower| {
        let run = find(it, "work")?.runs.first()?;
        run.primary_session.is_some().then(|| talk_of(run))
    };
    let talk = client.until("the session of the run", has_begun).await;
    client.open(&talk, None).await;
    rig.release("much");
    let failed = |it: &Follower| Some(it.chat(&talk).turns.last()?.id.clone());
    let turn = client.until("the end at the limit", failed).await;
    let count = rig.requests().len();
    let resume = json!({ "type": "chat/turnResume", "turnId": turn });
    let resume: StateAction = serde_json::from_value(resume).unwrap();
    let refused = client.client.dispatch(&talk.chat, &resume).await;
    let why = refused.unwrap_err().to_string();
    let expected = "\"Work\" has reached its limit of 1 credit a day. Raise that first";
    assert!(why.contains(expected), "{why}");
    fs::remove_dir(&in_the_way).unwrap();
    is_at_limit(&ran(&mut client, "work", 1).await);
    assert_eq!(rig.requests().len(), count);
}

/// The model has declined, and that doesn't have to be the last word. The user lets it go on.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_the_model_has_declined_can_go_on() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let declines = Step {
        refuses: true,
        ..say("No.")
    };
    let work = prompt("Work", &[declines, say("Done after all.")]);
    let work = define(&rig, "Work", "today at 9:00", &work);
    add(&client, "work", work).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    let run = ran(&mut client, "work", 1).await;
    assert_eq!(about(&run).said, "The model declined to go on.");
    let goes_on = AutomationDefinitionPatch {
        enabled: Some(true),
        ..Default::default()
    };
    update(&client, "work", goes_on).await.unwrap();
    let is_gone = |it: &Follower| find(it, "work").is_none().then_some(());
    client.until("the end of the work", is_gone).await;
    let talk = talk_of(&run);
    client.open(&talk, None).await;
    let last = client.chat(&talk).turns.last().unwrap();
    assert!(text(last).ends_with("Done after all."), "{last:?}");
}

/// The answer to a prompt gets lost, so the phone sends it once more. By then, a reminder has come, and that
/// one waits for the network. It has nothing to do with the prompt, so it still comes.
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_that_comes_twice_takes_nothing_over() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host_with(&[(RETRIES, "0")]);
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    let hi = prompt("Hi", &[say("Hello.")]);
    client.prompt(&talk, "hi", &hi).await.unwrap();
    client.end_of(&talk, "hi").await;
    let fails = Step {
        fail: 1,
        error: Some(script::Failure::Connection),
        ..say("Call Anna.")
    };
    let remind = prompt("Remind", &[fails]);
    let remind = define_in(&rig, &talk, "Anna", "at 9:00", &remind);
    add(&client, "anna", remind).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    waits_for(&mut client, "anna", Some(Waits::Trouble)).await;
    client.prompt(&talk, "hi", &hi).await.unwrap();
    settle(&mut client).await;
    waits_for(&mut client, "anna", Some(Waits::Trouble)).await;
    set_clock(&rig, &at("09:15:00"));
    assert_eq!(turn(&mut client, &talk, 2).await, "Call Anna.");
}

/// After a failure, the user writes something else, and the host dies before the automation has heard of that.
/// But the session knows it.
#[tokio::test(flavor = "multi_thread")]
async fn a_takeover_outlasts_a_host_that_dies_too_early() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let talk = client.new_session(&rig).await;
    let much = Step {
        credits: 1,
        ..call("run", json!({ "id": "much" }))
    };
    let once = prompt("Look", &[much, say("Never.")]);
    let mut once = define_in(&rig, &talk, "Once", "at 9:00", &once);
    extra(&mut once, |it| it.limit = Some(1));
    add(&client, "once", once).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    let problem = |it: &Follower| EntryExtra::of(find(it, "once")?).problem;
    client.until("the end at the limit", problem).await;
    let file = rig.place.folder.join("automations.json");
    let before = fs::read(&file).unwrap();
    client
        .ask(&talk, &prompt("Leave it", &[say("Fine.")]))
        .await;
    let is_gone = |it: &Follower| find(it, "once").is_none().then_some(());
    client.until("the end of the automation", is_gone).await;
    rig.kill_host();
    fs::write(&file, before).unwrap();
    rig.start_host();
    let mut client = follow(&rig).await;
    client.until("the end of the automation", is_gone).await;
}

/// It's over and has reached its limit, but its tests hang, and their end would still wake the agent. Then
/// the host dies, and they with it.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_has_just_started_knows_who_is_at_the_limit() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host_with(&[(SILENCE, "500")]);
    let mut client = follow(&rig).await;
    rig.hold("tests");
    let hangs = Step {
        credits: 1,
        ..say("They hang.")
    };
    let steps = [say("I'm testing."), hangs, say("They're green.")];
    let mut tests = define(&rig, "Tests", "every day at 9:00", &leaves("tests", steps));
    extra(&mut tests, |it| it.limit = Some(1));
    add(&client, "tests", tests).await.unwrap();
    set_clock(&rig, &at("08:59:59"));
    let run = ran(&mut client, "tests", 1).await;
    assert_eq!(about(&run).said, "They hang.");
    let count = rig.requests().len();
    for _ in 0..5 {
        rig.kill_host();
        rig.start_host();
        let mut client = follow(&rig).await;
        let is_at_limit = |it: &Follower| {
            let run = find(it, "tests")?.runs[0].clone();
            matches!(run.lifecycle, AutomationRunLifecycle::Failed(_)).then_some(())
        };
        client.until("the failure at the limit", is_at_limit).await;
        assert_eq!(rig.requests().len(), count);
    }
    // On the next day, somebody lets it go on.
    set_clock(&rig, &on(5, "00:10:00"));
    let mut client = follow(&rig).await;
    let talk = talk_of(&run);
    client.open(&talk, None).await;
    let failed = client.chat(&talk).turns.last().unwrap().id.clone();
    let resume = json!({ "type": "chat/turnResume", "turnId": failed });
    act(&client, &talk.chat, resume).await;
    assert_eq!(turn(&mut client, &talk, 3).await, "They're green.");
    let run = is_good(&mut client, "tests", &run).await;
    is_result(&run, "They're green.", 3 + 50);
}
