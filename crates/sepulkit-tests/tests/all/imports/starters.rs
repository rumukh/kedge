//! Who has started a session of Copilot.

use std::process::Child;

use sepulkit_link::{CALL_MARK, extension::Starter};
use sepulkit_tests::{REAL_TOOLS, script::call};
use uuid::Uuid;

use super::*;
use crate::{cli, rig::end_of};

const COPILOT_CLI: &str = env!("CARGO_BIN_EXE_sepulkit-test-copilot");

impl Follower {
    /// What the list says about these sessions. All of them have to be there.
    async fn starters<const N: usize>(&self, talks: [&Talk; N]) -> [Option<Starter>; N] {
        let list = self.list().await;
        talks.map(|talk| {
            let found = list.iter().find(|it| it.resource == talk.session);
            extra(found.unwrap().meta.as_ref()).started_by
        })
    }
}

fn by(talk: &Talk, title: &str) -> Option<Starter> {
    Some(Starter {
        session: Some(talk.session.clone()),
        title: title.into(),
    })
}

/// It's in the app's database, and the user can change it there at any time.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_of_the_app_says_who_has_started_it() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.set(&json!({ ONLY_WHEN_OPENED: false }));
    let talks = [1, 2, 3, 4].map(|number| {
        let mut log = new_log(&copilot, &rig, number);
        log.prompt("Hi");
        let about = log.folder.join("workspace.yaml");
        let text = fs::read_to_string(&about).unwrap();
        fs::write(about, text.replace("github/cli", "github/autopilot")).unwrap();
        talk_of(&log)
    });
    let [parent, child, chat, orphan] = &talks;
    let gone = Talk::named(&Uuid::from_u128(9).to_string());
    let app = copilot.database();
    let sql = format!(
        "ALTER TABLE workspaces ADD COLUMN creator_session_id TEXT;
         CREATE TABLE chat_parent_links (session_id TEXT, parent_session_id TEXT);
         INSERT INTO sessions VALUES ('{parent}', 'Parent', NULL), ('{child}', NULL, NULL),
             ('{chat}', 'Chat', NULL), ('{orphan}', NULL, NULL), ('{gone}', 'Gone', NULL);
         INSERT INTO workspaces VALUES ('{child}', 'Child', NULL, '{parent}'),
             ('{orphan}', 'Orphan', NULL, '{gone}');
         INSERT INTO chat_parent_links VALUES ('{chat}', '{child}');",
        parent = parent.name(),
        child = child.name(),
        chat = chat.name(),
        orphan = orphan.name(),
        gone = gone.name(),
    );
    app.execute_batch(&sql).unwrap();
    rig.start_host();
    let mut client = rig.client().await;
    let all = [parent, child, chat, orphan];
    let mut expected = [
        None,
        by(parent, "Parent"),
        by(child, "Child"),
        by(&gone, "Gone"),
    ];
    assert_eq!(client.starters(all).await, expected);

    // It's the same wherever the session is, and also after the user has gone on with it.
    client.open_all(child).await;
    assert_eq!(client.extra(child).started_by, expected[1]);
    client.ask(child, &prompt("Go on", &[say("Gladly.")])).await;
    assert_eq!(client.import(true).await.new, 3);
    assert_eq!(client.extra(child).started_by, expected[1]);
    assert_eq!(client.starters(all).await, expected);

    // In the app, the user takes one out from under the other. Another one gets a new parent.
    let sql = format!(
        "UPDATE workspaces SET creator_session_id = NULL WHERE name = 'Child';
         UPDATE workspaces SET creator_session_id = '{}' WHERE name = 'Orphan';",
        parent.name()
    );
    app.execute_batch(&sql).unwrap();
    client.import(false).await;
    expected[1] = None;
    expected[3] = by(parent, "Parent");
    let is_alone = |it: &Follower| it.extra(child).started_by.is_none().then_some(());
    client.until("the open one to be alone", is_alone).await;
    for (talk, starter) in [(child, &expected[1]), (orphan, &expected[3])] {
        let has_heard = |event: &Event| {
            let Event::SessionChanged { session, changes } = event else {
                return false;
            };
            let meta = changes.meta.as_ref();
            *session == talk.session
                && meta.is_some_and(|it| extra(Some(it)).started_by == *starter)
        };
        let has_heard = |it: &Follower| it.events.iter().any(has_heard).then_some(());
        client.until("what's new in the list", has_heard).await;
    }
    assert_eq!(client.starters(all).await, expected);

    // That one doesn't need the other.
    client.delete(parent).await.unwrap();
    client.import(false).await;
    let others = [child, chat, orphan];
    assert_eq!(client.starters(others).await, expected[1..]);
    client.open(orphan, None).await;
    assert_eq!(client.extra(orphan).started_by, expected[3]);

    // All of it is still known when there's no Copilot any more.
    rig.kill_host();
    drop(app);
    fs::remove_file(copilot.home().join("data.db")).unwrap();
    fs::remove_dir_all(copilot.home().join("session-state")).unwrap();
    rig.start_host();
    let client = rig.client().await;
    assert_eq!(client.starters(others).await, expected[1..]);
}

fn start_copilot(rig: &Rig, arguments: &[&str]) -> Child {
    let mut command = rig.command_for(COPILOT_CLI);
    // An agent of Sepulkit may run these tests.
    command.env_remove(CALL_MARK).args(arguments);
    command.spawn().unwrap()
}

/// The CLI itself doesn't say that, but its process does as long as it runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_of_the_cli_belongs_to_the_agent_that_has_started_it() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.set(&json!({ ONLY_WHEN_OPENED: false }));
    let mut log = new_log(&copilot, &rig, 1);
    log.prompt("Hi");
    let about = log.folder.join("workspace.yaml");
    let text = fs::read_to_string(&about).unwrap();
    fs::write(about, format!("{text}created_at: 2026-01-01T00:00:00Z\n")).unwrap();
    let old = talk_of(&log);
    let hold = copilot.home().join("hold");
    fs::write(&hold, "").unwrap();
    let home = copilot.home().to_str().unwrap();

    // It doesn't matter who has started the host.
    let variables = [(REAL_TOOLS, "1"), ("COPILOT_AGENT_SESSION_ID", old.name())];
    rig.start_host_with(&variables);
    cli::fine(&rig, &["allow-all", "on"]);
    let mut client = rig.client().await;
    let own = client.new_session(&rig).await;
    let [first, second, of_user] =
        [5, 6, 7].map(|number| Talk::named(&Uuid::from_u128(number).to_string()));
    let of_user_runs = start_copilot(&rig, &[home, of_user.name()]);
    // The first one starts the second one, and that one goes on with an old session.
    let run = if cfg!(windows) { "& " } else { "" };
    let names = [&first, &second, &old].map(Talk::name).join("' '");
    let command = format!("{run}'{COPILOT_CLI}' '{home}' '{names}'");
    let steps = [call("shell", json!({ "command": command })), say("Done.")];
    let asking = prompt("Ask Copilot", &steps);
    client.prompt(&own, "1", &asking).await.unwrap();

    let known = eventually("who has started it", || async {
        client.import(false).await;
        let list = client.list().await;
        let found = list.iter().find(|it| it.resource == second.session)?;
        extra(found.meta.as_ref()).started_by
    });
    // The model has given it that title.
    assert_eq!(Some(known.await), by(&first, ""));
    let all = [&first, &second, &old, &of_user];
    let expected = [by(&own, "Ask Copilot"), by(&first, ""), None, None];
    assert_eq!(client.starters(all).await, expected);

    // Nobody can ask these processes any more.
    rig.kill_host();
    fs::remove_file(&hold).unwrap();
    assert!(end_of(&mut { of_user_runs }).success());
    rig.start_host();
    let client = rig.client().await;
    assert_eq!(client.import(true).await.problems, []);
    assert_eq!(client.starters(all).await, expected);
}

/// An earlier version of Sepulkit may have been running at that time, and nobody has looked.
#[tokio::test(flavor = "multi_thread")]
async fn the_folder_of_a_session_of_the_cli_can_say_who_has_started_it() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.start_host();
    let mut client = rig.client().await;
    let own = client.new_session(&rig).await;
    client.ask(&own, &prompt("Listen", &[say("Done.")])).await;
    let shared = client.new_session(&rig).await;
    let scratch = |talk: &Talk| rig.place.folder.join("scratch").join(talk.name());
    // It could also be the agent of this one.
    let guest = Talk::named(&Uuid::now_v7().to_string());
    let in_shared = scratch(&shared).join("work");
    fs::create_dir_all(&in_shared).unwrap();
    client.create(&guest, &in_shared).await.unwrap();

    let mut number = 0;
    let places = [scratch(&own).join("a"), in_shared, rig.project()];
    let talks = places.map(|place| {
        number += 1;
        let mut log = new_log(&copilot, &rig, number);
        log.prompt("Hi");
        let about = format!("cwd: {}\nclient_name: github/cli\n", place.display());
        fs::write(log.folder.join("workspace.yaml"), about).unwrap();
        talk_of(&log)
    });
    client.import(false).await;
    let starters = client.starters(talks.each_ref()).await;
    assert_eq!(starters, [by(&own, "Listen"), None, None]);
}
