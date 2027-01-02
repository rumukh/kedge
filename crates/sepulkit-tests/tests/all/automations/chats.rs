//! Automations that aren't about a project. Each run is a chat, and all of them have one folder.

use ahp_types::{commands::RunAutomationResult, common::ROOT_RESOURCE_URI};
use sepulkit_link::{
    automations::set_folder,
    extension::{Along, DeleteSession, GOES_ALONG, GoesAlong, to_meta},
};
use sepulkit_tests::REAL_TOOLS;

use super::*;

/// What would go together with these sessions.
async fn goes_along(client: &Follower, sessions: &[&Talk]) -> Along {
    let sessions = sessions.iter().map(|talk| talk.session.clone());
    let params = GoesAlong {
        channel: ROOT_RESOURCE_URI.into(),
        sessions: sessions.collect(),
    };
    client.client.request(GOES_ALONG, params).await.unwrap()
}

async fn delete(client: &Follower, talk: &Talk, folder: &Path) {
    let with_folders = vec![files::uri(folder)];
    let extra = to_meta(&DeleteSession { with_folders });
    let params = json!({ "channel": talk.session, "_meta": extra });
    let client = &client.client;
    let deleted = client.request::<serde_json::Value>("disposeSession", params);
    deleted.await.unwrap();
}

async fn remove(client: &Follower, id: &str) {
    let resource = format!("{AUTOMATION}{id}");
    let removed = StateAction::AutomationRemoved(AutomationRemovedAction { resource });
    change(client, removed).await.unwrap();
}

async fn folder_of(client: &Follower, talk: &Talk) -> PathBuf {
    let summary = summary_of(client, talk).await;
    assert_eq!(summary.project, None);
    files::path(&summary.working_directories.unwrap()[0]).unwrap()
}

/// So each of them finds what the last one has left, and so does the command that looks first. Nobody loses it as long
/// as they haven't said that it can go.
#[tokio::test(flavor = "multi_thread")]
async fn all_runs_work_in_the_folder_of_their_automation() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    let mut client = follow(&rig).await;
    let write = call("write", json!({ "path": "rates.csv", "content": "1" }));
    let daily = prompt("Save the rates", &[write, say("Done.")]);
    let mut daily = define(&rig, "Daily", "every day at 9:00", &daily);
    set_folder(&mut daily, None);
    add(&client, "daily", daily.clone()).await.unwrap();
    extra(&mut daily, |it| it.look = Some("echo x > seen.txt".into()));
    add(&client, "looks", daily.clone()).await.unwrap();
    extra(&mut daily, |it| it.look = Some("exit 1".into()));
    add(&client, "broken", daily).await.unwrap_err();
    let chats = rig.place.folder.join("chats");
    let all = || {
        let all = fs::read_dir(&chats).unwrap().flatten();
        all.map(|it| it.path()).collect::<Vec<_>>()
    };
    let only = async |count: usize| {
        let is_so = async || (all().len() == count).then_some(());
        eventually("the end of a folder that nobody needs", is_so).await;
    };
    only(2).await;
    assert!(all().iter().any(|it| it.join("seen.txt").exists()));
    remove(&client, "looks").await;

    set_clock(&rig, &at("08:59:59"));
    let first = talk_of(&ran(&mut client, "daily", 1).await);
    set_clock(&rig, &on(5, "08:59:59"));
    let second = talk_of(&ran(&mut client, "daily", 2).await);
    let folder = folder_of(&client, &first).await;
    assert_eq!(folder_of(&client, &second).await, folder);
    assert_eq!(folder.parent(), Some(&*chats));
    assert!(folder.join("rates.csv").exists());

    // The next one needs it.
    assert_eq!(goes_along(&client, &[&first, &second]).await.count, 0);
    delete(&client, &first, &folder).await;
    assert!(folder.join("rates.csv").exists());
    remove(&client, "daily").await;
    assert_eq!(goes_along(&client, &[&second]).await.names, ["rates.csv"]);
    delete(&client, &second, &folder).await;
    // There was something in the other one, and nobody was asked about that.
    only(1).await;
    assert!(!folder.exists());
}

/// Old runs without news are deleted by themselves. But if that's the last one that knows of something its agent has
/// made, it stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_has_left_something_is_not_forgotten() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    let mut client = follow(&rig).await;
    let write = call("write", json!({ "path": "rates.csv", "content": "1" }));
    let quiet = prompt("Save the rates", &[write, say(NOTHING)]);
    let mut rates = define(&rig, "Rates", "every 10 minutes", &quiet);
    set_folder(&mut rates, None);
    add(&client, "rates", rates.clone()).await.unwrap();
    set_clock(&rig, &at("08:09:59"));
    let first = ran(&mut client, "rates", 1).await;
    let folder = folder_of(&client, &talk_of(&first)).await;
    // From now on, it works in a project, and has nothing more to write.
    let mut new = rates.clone();
    set_folder(&mut new, Some(files::uri(&rig.project())));
    new.message = automations::message(&prompt("Look", &[say(NOTHING)]));
    let changes = automations::difference(&rates, new);
    update(&client, "rates", changes).await.unwrap();

    for run in 2..=23 {
        let wish = json!({
            "channel": AUTOMATIONS, "automation": format!("{AUTOMATION}rates"), "requestId": run.to_string(),
        });
        let wish = client.client.request("runAutomation", wish);
        let begun: RunAutomationResult = wish.await.unwrap();
        let is_done = |it: &Follower| {
            let run = find(it, "rates")?.runs.first()?;
            (run.resource == begun.resource && is_over(run)).then_some(())
        };
        client.until(&format!("run {run}"), is_done).await;
    }
    // The two after the first one are gone.
    let is_done = async || (client.list().await.len() == 21).then_some(());
    eventually("the end of the old ones", is_done).await;
    summary_of(&client, &talk_of(&first)).await;
    assert!(folder.join("rates.csv").exists());
}
