//! Boards and keys through the real protocol, and the pictures that agents get of their panels.

use ahp_types::state::{Turn, TurnState};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use sepulkit_link::{
    extension::NoteExtra,
    extensions::{Changed, Event as Done, ListedStatus, Place},
};
use sepulkit_tests::script::{prompt, say};
use serde_json::{Value, json};

use crate::{
    extensions::{change, click, ext, notes, panel, publish, start, start_on},
    rig::{APP, Follower, Rig, Talk, calls},
};

/// Whoever has filled a row of three has won. The first cell is red, so a picture can be recognized.
const GAME: &str = r##"
import { assertEqual, board, button, column, extension, text } from "sepulkit";

export default extension({
  name: "game",
  description: "A small game.",
  sessionState: { cells: {} as Record<string, string>, at: [1, 1] as [number, number], buttons: 0 },
  panels: {
    main: {
      title: "Game",
      view: ({ sessionState: game }) =>
        column([
          board({
            id: "grid",
            label: "Game",
            rows: 3,
            columns: 3,
            cell: (row, column) => ({
              text: game.cells[`${row}/${column}`],
              fill: row + column === 0 ? "#ff0000" : undefined,
            }),
            selected: game.at,
            onSelect(row, column) {
              game.at = [row, column];
            },
            onRightClick(row, column) {
              delete game.cells[`${row}/${column}`];
            },
          }),
          button({ id: "more", label: "More", onClick: () => (game.buttons = 100) }),
          button({
            id: "clear",
            label: "Clear",
            confirm: "Start again?",
            onClick: () => (game.cells = {}),
          }),
          ...Array.from({ length: game.buttons }, (_, number) =>
            button({ id: `b${number}`, label: `${number}`, onClick() {} }),
          ),
          text(`${Object.keys(game.cells).length} of 9`),
        ]),
      onKey(key, { sessionState: game, cell }) {
        if (cell) game.cells[`${cell.row}/${cell.column}`] = key;
      },
    },
  },
  tests: {
    async "a row can be filled"({ panel, sessionState: game }) {
      const main = panel("main");
      await main.click("grid/0/0");
      for (const key of ["1", "ArrowRight", "2", "ArrowRight", "3"]) await main.key(key);
      assertEqual(Object.keys(game.cells).length, 3);
    },
  },
});
"##;

/// What the calls of a turn have returned: their texts, and their pictures.
async fn contents(client: &Follower, turn: &Turn) -> Vec<(String, Vec<Vec<u8>>)> {
    let mut contents = Vec::new();
    for call in calls(&turn.response_parts) {
        let call = serde_json::to_value(call).unwrap();
        let (mut texts, mut pictures) = (Vec::new(), Vec::new());
        for part in call["content"].as_array().into_iter().flatten() {
            if let Some(text) = part["text"].as_str() {
                texts.push(text.to_owned());
            }
            if part["contentType"] == "image/png" {
                let params = json!({ "channel": "ahp-root://", "uri": part["uri"] });
                let read = client.client.request::<Value>("resourceRead", params);
                let data = read.await.unwrap()["data"].take();
                pictures.push(BASE64_STANDARD.decode(data.as_str().unwrap()).unwrap());
            }
        }
        contents.push((texts.join("\n"), pictures));
    }
    contents
}
/// The width and the height of a PNG.
fn size(png: &[u8]) -> (u32, u32) {
    assert_eq!(&png[1..4], b"PNG");
    let number = |start: usize| u32::from_be_bytes(png[start..start + 4].try_into().unwrap());
    (number(16), number(20))
}

/// Nobody has to take a picture of the screen for that.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_sees_its_panels() {
    let mut rig = Rig::with_extensions();
    rig.programs.as_mut().unwrap().app = Some(APP.into());
    let (rig, mut client, talk) = start_on(rig).await;
    rig.file("game.ts", GAME);
    rig.file("wrong.ts", &change(GAME, "length, 3)", "length, 4)"));
    let check = |file: &str| ext("sepulkit.publish", json!({ "path": file, "check": true }));
    let show = json!({ "extension": "game", "panel": "main" });
    let steps = [
        check("wrong.ts"),
        check("game.ts"),
        publish("game.ts"),
        ext("sepulkit.show", show),
        say("There it is."),
    ];
    let turn = client.ask(&talk, &prompt("Make a game", &steps)).await;
    assert!(turn.state == TurnState::Complete, "{turn:?}");
    let contents = contents(&client, &turn).await;

    let (wrong, pictures) = &contents[0];
    assert!(wrong.starts_with("Repair this:"), "{wrong}");
    assert!(wrong.contains("expected 4, but it's 3"), "{wrong}");
    assert!(!pictures.is_empty(), "how far did it get? {wrong}");

    let (checked, pictures) = &contents[1];
    assert!(
        checked.starts_with("Nothing is wrong with game."),
        "{checked}"
    );
    assert!(checked.contains("a row can be filled"), "{checked}");
    // At the beginning, and as the test has left it.
    assert_eq!(pictures.len(), 2, "{checked}");
    for picture in pictures {
        let (width, height) = size(picture);
        assert_eq!(width, 2 * 380);
        assert!((400..700).contains(&height), "{height}");
    }
    assert_ne!(pictures[0], pictures[1]);

    let (published, pictures) = &contents[2];
    assert!(
        published.starts_with("Version 1 of game is live."),
        "{published}"
    );
    assert_eq!(pictures.len(), 2);
    let (shown, pictures) = &contents[3];
    assert!(shown.starts_with("The user sees it now"), "{shown}");
    assert_eq!(pictures.len(), 1);
}

async fn game(client: &mut Follower, rig: &Rig, talk: &Talk) -> String {
    rig.file("game.ts", GAME);
    let steps = [publish("game.ts"), say("Done.")];
    let turn = client.ask(talk, &prompt("Make a game", &steps)).await;
    let (text, pictures) = contents(client, &turn).await.remove(0);
    // This computer doesn't have the app, and the agent hears that.
    let end =
        "hides the panels.\n\nThere are no pictures, because Sepulkit's app isn't on this device.";
    assert!(pictures.is_empty() && text.ends_with(end), "{text}");
    let uri = panel(talk, "game.main");
    client.open_panel(&uri).await;
    client.sees(&uri, "0 of 9").await;
    uri
}

#[tokio::test(flavor = "multi_thread")]
async fn a_board_hears_the_mouse_and_the_keyboard() {
    let (rig, mut client, talk) = start().await;
    let uri = game(&mut client, &rig, &talk).await;
    assert!(client.mirror.panels[&uri].keys);
    let go = |row: u32, column: u32| Done::Change {
        id: "grid".into(),
        value: Changed::Cell(Place(row, column)),
    };
    let press = |key: &str, at: Option<Place>| Done::Key {
        key: key.into(),
        typed: None,
        at: at.map(|at| ("grid".into(), at)),
    };
    client.does(&uri, go(2, 1)).await.unwrap();
    client
        .does(&uri, press("7", Some(Place(2, 1))))
        .await
        .unwrap();
    client.sees(&uri, "· 7 ·").await;
    client.sees(&uri, "The cursor is at (#grid/2/1).").await;
    client.does(&uri, press("8", None)).await.unwrap();
    client.sees(&uri, "1 of 9").await;
    let right = Done::Cell {
        id: "grid".into(),
        cell: Place(2, 1),
        right: true,
    };
    client.does(&uri, right).await.unwrap();
    client.sees(&uri, "0 of 9").await;
    // It has no such cell, and nobody may believe that something has happened.
    let refused = client.does(&uri, go(3, 0)).await.unwrap_err();
    assert!(refused.to_string().contains("has no cell 3,0"), "{refused}");
}

/// The first sudoku of the owner went off after three seconds, because its board was only empty in the
/// check. And with it, everything that he had done was gone.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_that_gets_too_large_takes_nothing_back() {
    let (rig, mut client, talk) = start().await;
    let uri = game(&mut client, &rig, &talk).await;
    let key = Done::Key {
        key: "7".into(),
        typed: None,
        at: Some(("grid".into(), Place(0, 0))),
    };
    client.does(&uri, key).await.unwrap();
    client.sees(&uri, "1 of 9").await;
    client.does(&uri, click("more")).await.unwrap();
    client.sees(&uri, "more in it now than can be drawn").await;
    let listed = client.extension("game", |it| it.version == 1).await;
    assert_eq!(listed.status, ListedStatus::On);
    // The buttons are still there, and what has to be asked before, too.
    let refused = client.does(&uri, click("clear")).await.unwrap_err();
    let refused = format!("{refused:?}");
    assert!(refused.contains("Start again?"), "{refused}");

    // The agent hears how much is possible, once.
    let turn = client.ask(&talk, &prompt("Hello", &[say("Hello.")])).await;
    let heard = notes(&turn, &NoteExtra::News).join("\n");
    assert!(heard.contains("In version 1 of game"), "{heard}");
    assert!(heard.contains("It has 102 buttons, and"), "{heard}");
    let turn = client.ask(&talk, &prompt("Again", &[say("Hello.")])).await;
    assert_eq!(notes(&turn, &NoteExtra::News), Vec::<String>::new());

    // With less in it, the next version goes on where the user was.
    rig.file(
        "game.ts",
        &change(GAME, "length: game.buttons", "length: 3"),
    );
    let steps = [publish("game.ts"), say("Done.")];
    client.ask(&talk, &prompt("Repair it", &steps)).await;
    client.sees(&uri, "1 of 9").await;
}
