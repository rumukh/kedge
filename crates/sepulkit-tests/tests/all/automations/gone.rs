//! What an automation needs isn't there any more: its session, its folder or its model.

use sepulkit_link::automations::{LostSession, set_folder};

use super::*;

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
            folder: Some(folder.clone())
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

    let elsewhere = goes_on(&client, "daily", |it| set_folder(it, folder.clone()));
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
