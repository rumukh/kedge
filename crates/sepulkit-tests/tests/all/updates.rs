//! One device brings another one to the latest release of Sepulkit.

use sepulkit_link::devices::Rights;
use sepulkit_tests::{
    Flavour,
    script::{call, prompt, say},
};
use serde_json::json;

use crate::{
    cli::{end, start},
    pair::{Pair, Weather},
    published::{self, Releases},
    remote::{as_json, run},
    rig::{Follower, Talk, is_complete},
};

/// The owner is at the server, and somebody at a laptop has full control.
async fn paired() -> (Pair, Releases, Follower, Talk) {
    let (server, line, releases) = published::server().await;
    let mut owner = server.client().await;
    let talk = owner.new_session(&server).await;
    let pair = Pair::between(server, line, Rights::Full).await;
    (pair, releases, owner, talk)
}

#[tokio::test(flavor = "multi_thread")]
async fn another_device_changes_to_the_latest_release() {
    let (pair, releases, mut owner, talk) = paired().await;
    let server = &pair.server;
    let ask = |arguments: &[&str]| run(pair.sepulkit(&["update"]).args(arguments));
    let nothing = ask(&["--check"]);
    assert!(nothing.err.contains("There's nothing at"), "{nothing:?}");

    releases.publish(server, "0.2.0");
    let news = json!({
        "current": "0.1.0", "latest": "0.2.0", "about": "What's new in 0.2.0.", "isNew": true,
    });
    assert_eq!(as_json(&mut pair.sepulkit(&["update", "--check"])), news);
    let words = "Sepulkit 0.2.0 is there. What's new in 0.2.0.\n\
                 `sepulkit --on server update` changes to it.\n";
    assert_eq!(ask(&["--check"]).out, words);
    assert_eq!(owner.version(), "0.1.0");

    let done = ask(&[]);
    let words = "Sepulkit on server is the version 0.2.0 now.";
    assert!(done.out.starts_with(words), "{done:?}");
    let again = "server has the latest version already, Sepulkit 0.2.0.\n";
    assert_eq!(ask(&[]).out, again);
    owner.settles("0.2.0").await;
    assert!(is_complete(&owner.ask(&talk, "Are you there?").await));

    // The last version is there again, and whoever wanted the new one hears why.
    for (number, flavour, why) in [
        (
            "0.3.0",
            Flavour::FailsItsCheck,
            "doesn't like this computer",
        ),
        ("0.4.0", Flavour::CrashesAtTheStart, "It crashed"),
    ] {
        releases.publish_with(server, number, flavour);
        let done = ask(&[]);
        assert_eq!(done.code, 1);
        let last = done.err.trim().lines().last().unwrap();
        assert!(
            last.starts_with("sepulkit: It's still the version 0.2.0.") && last.contains(why),
            "{done:?}"
        );
    }
    assert!(is_complete(&owner.ask(&talk, "And now?").await));
    assert_eq!(owner.version(), "0.2.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_update_goes_on_without_a_connection() {
    let (pair, releases, mut owner, _) = paired().await;
    releases.publish(&pair.server, "0.2.0");
    releases.hold(true);
    let update = start(&mut pair.sepulkit(&["update"]));
    releases.until_waiting(1).await;
    // The laptop asks again, and that's still the same update.
    pair.line.cut();
    let other = pair.client().await;
    other.list().await;
    pair.line.set(Weather::Gone);
    releases.hold(false);
    // By then, another host is there.
    owner.settles("0.2.0").await;
    pair.line.set(Weather::Fine);
    let done = end(update);
    let words = "Sepulkit on server is the version 0.2.0 now.";
    assert!(done.out.starts_with(words), "{done:?}");
    assert_eq!(releases.downloads(), 1);
}

/// Whatever it wanted, the owner may not want it.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_device_updates_nothing_any_more() {
    for has_arrived in [false, true] {
        let (pair, releases, mut owner, talk) = paired().await;
        let server = &pair.server;
        releases.publish(server, "0.2.0");
        releases.hold(!has_arrived);
        server.hold("long");
        let long = [call("run", json!({ "id": "long" })), say("Fine.")];
        let long = prompt("A long one", &long);
        owner.prompt(&talk, "long", &long).await.unwrap();
        server.command("long").await;

        let update = start(&mut pair.sepulkit(&["update"]));
        let mut expected = json!({ "sessions": [], "signIn": false });
        if has_arrived {
            let waits = |it: &Follower| it.host().change.as_ref()?.waiting.clone();
            owner.until("a version that waits", waits).await;
            expected["change"] = json!("0.2.0");
        } else {
            releases.until_waiting(1).await;
        }
        expected["update"] = json!(!has_arrived);
        expected["busy"] = json!(0);
        let id = pair.laptop_id();
        let revoke = &mut server.sepulkit(&["devices", "revoke", id.as_str()]);
        assert_eq!(as_json(revoke)["ended"], expected);
        assert_eq!(end(update).code, 1);

        // Nobody waits for the release any more, or for the agents.
        releases.until_waiting(0).await;
        releases.hold(false);
        let is_over = |it: &Follower| it.host().change.is_none().then_some(());
        owner.until("no change", is_over).await;
        server.release("long");
        assert!(is_complete(&owner.end_of(&talk, "long").await));
        assert_eq!(owner.version(), "0.1.0");
        assert_eq!(server.versions().all().len(), 1 + usize::from(has_arrived));
    }
}
