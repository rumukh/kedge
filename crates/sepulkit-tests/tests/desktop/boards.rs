//! Boards in panels, with the mouse and with the keyboard.

use std::time::Duration;

use gpui_kit::{App, MouseButton, Pixels, Point};
use sepulkit_desktop::view::frame::Frame;
use sepulkit_link::extensions::Place;
use sepulkit_panels::PanelName;
use sepulkit_tests::script::{prompt, say};

use crate::{
    driver::{Driver, Part, pictures, play as play_with},
    extensions::{publish, rows},
    rig::Rig,
    tests::{draft, start},
};

pub const BOARDS: &str = include_str!("boards.ts");

pub fn a_board_is_played_with_the_mouse_and_the_keyboard() {
    let rig = Rig::with_extensions();
    rig.file("boards.ts", BOARDS);
    rig.start_host();
    Part::start(&rig, "boards/play").finish();
}

pub fn play(part: &str) {
    match part {
        "boards/play" => play_with(boards),
        _ => panic!("nobody knows the part {part}"),
    }
}

/// Shows a panel of the extension.
async fn show(app: &mut Driver, panel: &str) {
    let name = PanelName {
        extension: "boards".into(),
        panel: panel.into(),
    };
    let area = app.frame_now(|frame, _| frame.area().clone());
    app.window(|_, cx| area.update(cx, |area, cx| area.open(name, cx)));
    app.wait(Duration::from_millis(300)).await;
}

fn find(frame: &Frame, board: &str, cell: Place, cx: &App) -> Option<Point<Pixels>> {
    let panel = frame.area().read(cx).panel(cx)?;
    panel.read(cx).place_of_cell(board, cell, cx)
}

async fn click(app: &mut Driver, board: &str, (row, column): (u32, u32), button: MouseButton) {
    let what = format!("the cell {row}/{column} of {board}");
    let cell = Place(row, column);
    let place = app
        .until(&what, |frame, cx| find(frame, board, cell, cx))
        .await;
    app.click_at(place, button, 1);
}

async fn until_says(app: &mut Driver, text: &str) {
    app.until_it(text, |frame, cx| {
        rows(frame, cx).iter().any(|row| row.contains(text))
    })
    .await;
}

async fn boards(app: &mut Driver) {
    start(app).await;
    let script = [publish("boards.ts"), say("There they are.")];
    app.write(&prompt("Make some boards", &script));
    app.press("enter");
    app.until_it("panel", |frame, cx| !rows(frame, cx).is_empty())
        .await;
    app.until_turns(1).await;
    app.write("A draft ");

    show(app, "sudoku").await;
    app.picture("1-sudoku");
    // Whoever clicks on a cell goes on with a digit, and the arrows lead to the next cell.
    click(app, "grid", (4, 4), MouseButton::Left).await;
    app.press("5");
    until_says(app, "Keys: 5").await;
    app.press("down");
    app.press("right");
    app.press("right");
    app.press("up");
    app.press("2");
    app.press("backspace");
    app.press("7");
    app.press("space");
    until_says(app, "Keys: 5 2 Backspace 7 Space").await;
    app.picture("2-played");
    // A button doesn't take the keys away.
    app.click_label("Clear");
    app.press("9");
    until_says(app, "Space 9").await;
    // Holding an arrow down leads to the edge, and not further.
    app.hold("left");
    app.hold("left");
    app.press("1");
    app.press("tab");
    app.picture("3-button");
    app.press("escape");
    app.press("escape");
    app.until_editor().await;
    assert_eq!(app.look(draft), "A draft ");
    app.picture("4-back");

    show(app, "chess").await;
    app.picture("5-chess");
    click(app, "chess", (6, 4), MouseButton::Left).await;
    until_says(app, "1 clicks").await;
    app.press("up");
    app.press("up");
    app.press("enter");
    until_says(app, "2 clicks").await;
    app.picture("6-moved");
    app.press("escape");
    app.until_editor().await;

    show(app, "mines").await;
    for place in [(3, 4), (8, 15), (12, 26), (2, 20)] {
        click(app, "field", place, MouseButton::Left).await;
    }
    click(app, "field", (5, 9), MouseButton::Right).await;
    click(app, "field", (14, 3), MouseButton::Right).await;
    until_says(app, "2 flags").await;
    app.picture("7-mines");
    for (number, panel) in ["month", "week", "year", "small"].iter().enumerate() {
        show(app, panel).await;
        app.picture(&format!("{}-{panel}", number + 8));
    }
    for place in [(1, 1), (0, 0), (2, 0)] {
        click(app, "small", place, MouseButton::Left).await;
        app.wait(Duration::from_millis(150)).await;
    }
    app.picture("12-played");
    show(app, "month").await;
    let day = app
        .until("a day", |frame, cx| find(frame, "month", Place(1, 4), cx))
        .await;
    app.move_to(day);
    app.wait(Duration::from_millis(900)).await;
    app.picture("13-title");
    if pictures().is_none() {
        return;
    }
    app.press("f1");
    app.type_in("theme night");
    app.press("enter");
    app.wait(Duration::from_millis(500)).await;
    let panels = ["sudoku", "chess", "mines", "month", "week", "year", "small"];
    for panel in panels {
        show(app, panel).await;
        app.picture(&format!("night-{panel}"));
    }
}
