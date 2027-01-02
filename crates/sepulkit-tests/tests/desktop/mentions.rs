//! Finding what was said in all conversations, below the sessions that have it in their title.

use std::{fs, time::Duration};

use gpui_kit::{App, Window, test::TestWindowExt as _};
use sepulkit_desktop::view::{frame::Frame, pane::Pane};
use sepulkit_link::devices::Rights;
use sepulkit_tests::script::{prompt, say};
use serde_json::json;

use crate::{
    copilot::{Copilot, Log},
    devices::{in_the_background, place, with_server},
    driver::{Driver, Part, Test, play as play_with},
    pair::Weather,
    rig::{Follower, Rig, Talk},
    tests::{is_called, state_of, tell_the_rig, until_told},
};

pub const PART: &str = "mentions";
pub const COPILOT_PART: &str = "mentions/copilot";
pub const SERVER_PART: &str = "mentions/server";

/// More turns than the window gets at first.
const MANY: usize = 60;

pub const ALL: &[Test] = &[
    ("what_was_said_comes_below_the_titles", || {
        in_the_background(async || {
            let rig = Rig::with_host();
            make_sessions(&rig).await;
            Part::start(&rig, PART).finish();
        });
    }),
    ("what_was_said_in_copilot_is_found_as_well", || {
        let copilot = Copilot::new();
        let rig = Rig::with_copilot(copilot.home());
        rig.set(&json!({ "import_in_background": false }));
        write_logs(&copilot, &rig);
        rig.start_host();
        Part::start(&rig, COPILOT_PART).finish();
    }),
    ("what_was_said_on_another_device_is_found_as_well", || {
        // Somebody who may only watch there can also look for something.
        with_server(Rights::ViewOnly, async |pair| {
            let mut client = pair.server.client().await;
            let talk = client.new_session(&pair.server).await;
            client.ask(&talk, "Nets").await;
            client.ask(&talk, "There was a pearl in the last net").await;
            go_on(&mut client, &talk).await;
            let mut client = pair.laptop.client().await;
            let talk = client.new_session(&pair.laptop).await;
            client.ask(&talk, "Oysters").await;
            client.ask(&talk, "Who has sold the pearl?").await;
            let part = Part::start(&pair.laptop, SERVER_PART);
            pair.laptop.wait_for_file("opened");
            pair.line.set(Weather::Gone);
            pair.laptop.tell("gone");
            pair.laptop.wait_for_file("alone");
            pair.line.set(Weather::Fine);
            part.finish();
        });
    }),
];

/// What was said before that is far above what a conversation shows at first.
async fn go_on(client: &mut Follower, talk: &Talk) {
    for number in 0..MANY {
        let answer = say(&format!("Answer {number}."));
        client.ask(talk, &prompt("Go on", &[answer])).await;
    }
}

/// The model repeats prompts without a script, and the user looks for a word in those.
async fn make_sessions(rig: &Rig) {
    let mut client = rig.client().await;
    let talk = client.new_session(rig).await;
    client.ask(&talk, "Oysters").await;
    let question = "Where do we keep the pearl until somebody wants to buy it? I'd rather not have it in the \
                    shop, because anybody could take it there.";
    client.ask(&talk, question).await;
    go_on(&mut client, &talk).await;
    let talk = client.new_session(rig).await;
    client.ask(&talk, "Clams").await;
    let answer =
        "There was nothing in any of them. The only pearl was in the oyster from yesterday.";
    let script = prompt("Open them", &[say(answer)]);
    // Only the model can read this. Otherwise, the user would have said it, too.
    let script = script.replace("pearl", "\\u0070earl");
    client.ask(&talk, &script).await;
    // It's in the title, too.
    let talk = client.new_session(rig).await;
    client.ask(&talk, "Sell the pearl").await;
}

fn write_logs(copilot: &Copilot, rig: &Rig) {
    let new = |number: u128, title: &str| -> Log {
        let log = copilot.session(number);
        let about = format!(
            "id: {}\ncwd: {}\nclient_name: github/cli\nname: {title}\n",
            log.id,
            rig.project().display()
        );
        fs::write(log.folder.join("workspace.yaml"), about).unwrap();
        log
    };
    let mut log = new(1, "The long one");
    for number in 0..MANY {
        log.prompt(&format!("Question {number}"));
        log.reply(&format!("Answer {number}."));
        if number == 2 {
            log.prompt("We keep the pearl in the oyster.");
            log.reply("Noted.");
        }
    }
    let mut log = new(2, "The short one");
    log.prompt("Ask somebody");
    let task = json!({ "description": "Look", "prompt": "Count them." });
    log.call("1", "task", task);
    let started = json!({ "toolCallId": "1", "agentName": "explore" });
    log.add_for("agent-1", "subagent.started", started);
    let said = json!({ "content": "There are seven black pearls.", "toolRequests": [] });
    log.add_for("agent-1", "assistant.message", said);
    log.result("1", "Seven.");
    log.reply("There are seven.");
}

pub fn play() {
    play_with(find_a_pearl);
}

pub fn play_with_copilot() {
    play_with(find_it_in_copilot);
}

pub fn play_with_server() {
    play_with(find_it_everywhere);
}

/// What's in the list besides titles, as a screen reader says it.
fn said(count: usize, window: &Window) -> Vec<String> {
    let places = (0..count).flat_map(|index| ["note", "place"].map(|kind| (kind, index)));
    let found = places.filter_map(|place| window.try_find(place));
    let labels = found.map(|it| it.label().expect("it has a label").to_owned());
    labels.collect()
}

async fn until_said(app: &mut Driver, expected: &[&str]) {
    let list = app.frame_now(|frame, _| frame.list().clone());
    app.until_drawn(|window, cx| {
        let found = said(list.read(cx).count(), window);
        // How much there's around the words depends on how wide the list is.
        let is_it = |(found, expected): (&String, &&str)| found.contains(expected);
        match found.len() == expected.len() && found.iter().zip(expected).all(is_it) {
            true => Ok(()),
            false => Err(format!("{expected:?}: {found:?}")),
        }
    })
    .await;
}

/// Waits until the conversation shows this line, and the words in it are marked.
async fn until_visible(app: &mut Driver, title: &str, line: &str) {
    let is_it = |pane: &Pane, cx: &App| {
        let transcript = pane.transcript().map(|it| it.read(cx));
        let is_there = transcript.is_some_and(|it| it.place_of(line).is_some() && it.has_mention());
        is_called(pane, title, cx) && is_there
    };
    app.until_pane(line, is_it).await;
}

fn is_there(frame: &Frame, title: &str, cx: &App) -> bool {
    state_of(frame, title, cx).is_some()
}

async fn find_a_pearl(app: &mut Driver) {
    app.until_it("the sessions", |frame, cx| {
        let titles = ["Oysters", "Clams", "Sell the pearl"];
        titles.iter().all(|title| is_there(frame, title, cx))
    })
    .await;
    app.press("ctrl-k");
    app.type_at_once("pearl");
    let expected = [
        "In your prompts",
        "You: Where do we keep the pearl until somebody",
        "In answers",
        "The only pearl was in the oyster from yesterday.",
    ];
    until_said(app, &expected).await;
    assert!(app.is_there(("session", 0_usize)) && !app.is_there(("session", 1_usize)));
    app.picture("found");

    // It's far above what the conversation shows at first.
    app.click(("place", 3_usize));
    until_visible(app, "Oysters", "Where do we keep the pearl").await;
    // The next picture is the first one with everything in its place.
    app.wait(Duration::from_millis(100)).await;
    app.picture("opened");
    // The search is still there, and the keys go on from the same place.
    app.press("ctrl-k");
    app.press("down");
    app.press("enter");
    until_visible(app, "Clams", "There was nothing in any of them.").await;

    // Ctrl+F knows what it's about.
    app.press("ctrl-f");
    app.until_label("found", "1 of 1").await;
    app.press("escape");
    app.until_gone("found").await;

    // Whoever is faster than the host still gets there.
    app.press("ctrl-k");
    app.type_at_once("somebody buy");
    app.press("enter");
    until_visible(app, "Oysters", "Where do we keep the pearl").await;
    app.press("ctrl-k");
    app.type_at_once("squid");
    until_said(app, &[]).await;
    app.press("escape");
    app.until_there(("head", 0_usize)).await;
    until_said(app, &[]).await;
}

/// Nobody has ever opened these. They get imported for it.
async fn find_it_in_copilot(app: &mut Driver) {
    app.until_it("the sessions", |frame, cx| {
        is_there(frame, "The long one", cx) && is_there(frame, "The short one", cx)
    })
    .await;
    app.press("ctrl-k");
    app.write("pearl");
    let expected = [
        "In your prompts",
        "You: We keep the pearl in the oyster.",
        "In answers",
        "Sub-agent: There are seven black pearls.",
    ];
    until_said(app, &expected).await;
    app.picture("found");
    app.press("enter");
    until_visible(app, "The long one", "We keep the pearl in the oyster.").await;
    app.press("ctrl-k");
    app.press("down");
    app.press("enter");
    until_visible(app, "The short one", "There are seven black pearls.").await;
    app.picture("sub-agent");
}

/// Each computer only knows what was said there, and the list shows it as if it was one.
async fn find_it_everywhere(app: &mut Driver) {
    app.until_it("the sessions", |frame, cx| {
        is_there(frame, "Nets", cx) && is_there(frame, "Oysters", cx)
    })
    .await;
    app.press("ctrl-k");
    app.type_at_once("pearl");
    let expected = [
        "In your prompts",
        "You: Who has sold the pearl?",
        "You: There was a pearl in the last net",
    ];
    until_said(app, &expected).await;
    app.picture("both");
    app.click(("place", 4_usize));
    until_visible(app, "Nets", "There was a pearl in the last net").await;
    assert_eq!(app.look(place).as_deref(), Some("server"));
    app.wait(Duration::from_millis(100)).await;
    app.picture("opened");

    tell_the_rig("opened");
    until_told(app, "gone").await;
    app.press("ctrl-k");
    app.type_at_once("pear");
    let missing = "What was said on server is missing, because there's no connection to it.";
    until_said(app, &[expected[0], expected[1], missing]).await;
    app.picture("alone");
    // There are no others, and that's not the whole truth.
    app.press("ctrl-k");
    app.type_at_once("nets pearl");
    until_said(app, &[missing]).await;
    app.picture("nothing");
    app.press("ctrl-k");
    app.type_at_once("pear");
    until_said(app, &[expected[0], expected[1], missing]).await;
    tell_the_rig("alone");
    until_said(app, &expected).await;
}
