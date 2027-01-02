//! Whose words the instructions are where an automation works. If an agent has set it up, it may have chosen a folder
//! with what a stranger has written.

use sepulkit_link::automations::set_folder;

use super::{allowed::change_by_agent, *};
use crate::chain::{OWN, THEIRS, is_users, with_clone};

/// The session of this run, once that's over.
async fn after(client: &mut Follower, id: &str, number: usize) -> Talk {
    let talk = talk_of(&ran(client, id, number).await);
    client.open(&talk, None).await;
    talk
}

/// In its own project, it does what the user would do, too. And as soon as they give an automation another folder,
/// that's their choice.
#[tokio::test(flavor = "multi_thread")]
async fn an_automation_of_an_agent_does_not_vouch_for_its_folder() {
    let rig = Rig::new();
    set_clock(&rig, &at("08:00:00"));
    rig.start_host();
    let mut client = follow(&rig).await;
    let clone = with_clone(&client, &rig).await;
    let agent = client.new_session(&rig).await;
    for (id, folder) in [("there", &clone), ("here", &rig.project())] {
        let look = prompt("Look", &[say("It's fine.")]);
        let mut definition = define(&rig, id, "every hour", &look);
        set_folder(&mut definition, Some(files::uri(folder)));
        let new = AutomationCreateRequestedAction {
            resource: format!("{AUTOMATION}{id}"),
            definition,
        };
        let new = StateAction::AutomationCreateRequested(Box::new(new));
        change_by_agent(&client, &agent, new).await;
    }
    // The next host has to know it.
    rig.kill_host();
    rig.start_host();
    let mut client = follow(&rig).await;
    set_clock(&rig, &at("08:59:59"));
    let there = after(&mut client, "there", 1).await;
    assert!(!is_users(&mut client, &there, THEIRS).await);
    let here = after(&mut client, "here", 1).await;
    assert!(is_users(&mut client, &here, OWN).await);

    let source = clone.join("src");
    fs::create_dir(&source).unwrap();
    for (folder, is_theirs) in [(None, false), (Some(source), true)] {
        let old = find(&client, "there").unwrap().definition.clone();
        let mut new = old.clone();
        new.title = "Another name".into();
        if let Some(folder) = folder {
            set_folder(&mut new, Some(files::uri(&folder)));
        }
        let changes = automations::difference(&old, new);
        update(&client, "there", changes).await.unwrap();
        let (number, time) = match is_theirs {
            false => (2, "09:59:59"),
            true => (3, "10:59:59"),
        };
        set_clock(&rig, &at(time));
        let there = after(&mut client, "there", number).await;
        assert_eq!(is_users(&mut client, &there, THEIRS).await, is_theirs);
    }
}
