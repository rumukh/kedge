//! What the user does in a panel, without a real window or a host. The test decides when the
//! extension answers.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use gpui_kit::{
    AppContext as _, Context, Entity, Focusable as _, IntoElement, ParentElement as _, Render,
    Styled as _, TestAppContext, VisualTestContext, Window,
    component::{self, Root, WindowExt as _},
    div, px, size,
    test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _},
};
use sepulkit_link::{
    client::Failure,
    extensions::{
        Changed, Event as Did, PANEL_EVENT, PanelEvent, Place, SHOW_ROWS, ShowRows, parts::Part,
    },
};
use sepulkit_transcript::parts::Sheet;
use serde_json::{Value, json};

use super::Panel;
use crate::{
    door::Door,
    fake::{Answer, CLOSE, Fake, OPEN},
    reader::Shown,
};

struct Frame(Entity<Panel>);

impl Render for Frame {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

struct User<'a> {
    host: Fake,
    panel: Entity<Panel>,
    last: Option<Arc<Sheet>>,
    /// The extension wants to hear keys.
    has_keys: bool,
    cx: &'a mut VisualTestContext,
}

impl<'a> User<'a> {
    fn new(cx: &'a mut TestAppContext, tree: Value) -> Self {
        cx.update(|cx| {
            component::init(cx);
            sepulkit_transcript::view::init(cx);
        });
        let host = Fake::default();
        let door = Door::new(host.clone());
        let mut shown = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let channel = "x-sepulkit-panel:/todo/todos/1".to_owned();
            let panel = cx.new(|cx| Panel::new(channel, "todo", BTreeMap::new(), door, cx));
            shown = Some(panel.clone());
            let frame = cx.new(|_| Frame(panel));
            Root::new(frame, window, cx)
        });
        let panel = shown.unwrap();
        cx.update(|window, cx| {
            let focus = panel.focus_handle(cx);
            window.focus(&focus, cx);
            window.activate_window();
        });
        cx.simulate_resize(size(px(400.0), px(600.0)));
        let mut user = Self {
            host,
            panel,
            last: None,
            has_keys: false,
            cx,
        };
        user.show(tree);
        user
    }

    /// The extension draws this.
    fn show(&mut self, tree: Value) {
        let part = Part::read(&tree.to_string()).unwrap();
        let sheet = Arc::new(Sheet::live(part, self.last.as_deref()));
        self.last = Some(sheet.clone());
        let shown = Arc::new(Shown {
            sheet: Some(sheet),
            keys: self.has_keys,
            ..Shown::default()
        });
        self.panel.update_in(self.cx, |panel, window, cx| {
            panel.show(shown, false, window, cx);
        });
        self.cx.run_until_parked();
    }

    /// `ctrl` stands for the key that does the same on macOS.
    fn keys(&mut self, keys: &str) {
        for key in keys.split(' ') {
            let key = match cfg!(target_os = "macos") {
                true => key.replace("ctrl-", "cmd-"),
                false => key.to_owned(),
            };
            self.cx.update(|window, cx| window.press(&key, cx));
            self.cx.run_until_parked();
        }
    }

    /// One letter after the other, as fast as nobody can.
    fn write(&mut self, text: &str) {
        for letter in text.chars() {
            self.cx
                .update(|window, cx| window.input(&letter.to_string(), cx));
            self.cx.run_until_parked();
        }
    }

    fn click(&mut self, label: &str) {
        self.cx.update(|window, cx| {
            window.render_frame(cx);
            let place = window.find_by_label(label).bounds().center();
            window.drag(place, place, cx);
        });
        self.cx.run_until_parked();
    }

    fn wait(&mut self, milliseconds: u64) {
        let time = Duration::from_millis(milliseconds);
        self.cx.executor().advance_clock(time);
        self.cx.run_until_parked();
    }

    /// What's in the field with this label.
    fn field(&mut self, label: &str) -> String {
        self.cx.update(|window, cx| {
            window.render_frame(cx);
            let field = window.find_by_label(label);
            field.value().unwrap_or_default().to_owned()
        })
    }

    fn is_disabled(&mut self, label: &str) -> bool {
        self.cx.update(|window, cx| {
            window.render_frame(cx);
            window.find_by_label(label).disabled() == Some(true)
        })
    }

    /// These are from an earlier window.
    fn restore(&mut self, texts: &[(&str, &str)]) {
        let texts = texts.iter();
        let texts = texts.map(|(id, text)| ((*id).to_owned(), (*text).to_owned()));
        self.panel.update_in(self.cx, |panel, window, cx| {
            panel.restore(texts.collect(), window, cx);
        });
        self.cx.run_until_parked();
    }

    /// What's nowhere else than in the fields.
    fn texts(&self) -> Vec<(String, String)> {
        let texts = self.panel.read_with(self.cx, Panel::texts);
        texts.into_iter().collect()
    }

    /// What's on its way to the extension.
    fn asked(&self) -> Vec<Did> {
        let events = self.host.asked(PANEL_EVENT).into_iter();
        let events = events.map(|asked| {
            let event: PanelEvent = serde_json::from_value(asked).unwrap();
            event.event
        });
        events.collect()
    }

    /// The extension is done with the first of these.
    fn answer(&mut self, answer: Answer) -> Did {
        let asked = self.host.answer(PANEL_EVENT, answer);
        let event: PanelEvent = serde_json::from_value(asked).unwrap();
        self.cx.run_until_parked();
        event.event
    }

    /// The rows of lists that somebody wants to see.
    fn wanted_rows(&self) -> Option<Vec<u32>> {
        let last = self.host.asked(SHOW_ROWS).pop()?;
        let wanted: ShowRows = serde_json::from_value(last).unwrap();
        wanted.rows.into_values().next()
    }
}

fn change(id: &str, value: impl Into<Value>) -> Did {
    let event = json!({ "change": { "id": id, "value": value.into() } });
    serde_json::from_value(event).unwrap()
}

fn click(id: &str) -> Did {
    Did::Click { id: id.into() }
}

/// A field that the extension listens to, and a button.
fn form(value: &str) -> Value {
    json!({ "kind": "row", "children": [
        { "kind": "input", "id": "draft", "label": "Draft", "value": value, "listens": true },
        { "kind": "button", "id": "add", "label": "Add" },
    ] })
}

#[gpui_kit::test]
fn typing_never_waits_and_nothing_gets_lost(cx: &mut TestAppContext) {
    let mut user = User::new(cx, form(""));
    user.click("Draft");
    user.write("milk");
    user.click("Add");
    assert_eq!(user.field("Draft"), "milk");
    // One change is on its way, and everything else waits for it.
    assert_eq!(user.asked(), [change("draft", "m")]);

    // The extension has heard of the first letter, and that's old by now.
    user.show(form("m"));
    assert_eq!(user.answer(Ok(Value::Null)), change("draft", "m"));
    assert_eq!(user.field("Draft"), "milk");
    assert_eq!(user.asked(), [change("draft", "milk")]);
    user.show(form("milk"));
    user.answer(Ok(Value::Null));

    // The click comes after everything that was written before it.
    assert_eq!(user.asked(), [click("add")]);
    user.write(" and");
    user.show(form(""));
    user.answer(Ok(Value::Null));
    assert_eq!(user.field("Draft"), "milk and");
}

#[gpui_kit::test]
fn the_extension_has_the_last_word(cx: &mut TestAppContext) {
    let mut user = User::new(cx, form(""));
    user.click("Draft");
    user.write("a");
    // It only wants digits, so nothing changes for it.
    user.answer(Ok(Value::Null));
    assert_eq!(user.field("Draft"), "");
    user.write("1");
    user.show(form("1"));
    user.answer(Ok(Value::Null));
    assert_eq!(user.field("Draft"), "1");
}

fn refused(why: &str) -> Answer {
    let error = json!({ "code": -32000, "message": why });
    Err(Failure::Refused(serde_json::from_value(error).unwrap()))
}

#[gpui_kit::test]
fn a_text_that_was_refused_stays_and_nothing_is_done_without_it(cx: &mut TestAppContext) {
    let mut user = User::new(cx, form(""));
    let failed = |user: &mut User| {
        let panel = &user.panel;
        panel.read_with(user.cx, |panel, _| panel.failed().map(str::to_owned))
    };
    user.click("Draft");
    user.write("milk");
    user.click("Add");
    user.answer(refused("Too short"));
    // The whole word may be better.
    assert_eq!(user.asked(), [change("draft", "milk")]);
    assert_eq!(failed(&mut user), None);
    user.answer(refused("No milk"));
    assert_eq!(user.asked(), []);
    assert_eq!(user.field("Draft"), "milk");
    assert_eq!(failed(&mut user).as_deref(), Some("No milk"));

    // The extension has to know what the user sees, also the next time.
    user.click("Add");
    assert_eq!(user.asked(), [change("draft", "milk")]);
    user.show(form("milk"));
    user.answer(Ok(Value::Null));
    assert_eq!(failed(&mut user), None);
    assert_eq!(user.asked(), [click("add")]);
    user.show(form(""));
    user.answer(Ok(Value::Null));
    assert_eq!(user.field("Draft"), "");

    // If it never takes this one, whoever insists can still use the rest of the panel.
    user.write("x");
    user.answer(refused("No x"));
    user.click("Add");
    assert_eq!(user.answer(refused("No x")), change("draft", "x"));
    assert_eq!(user.asked(), []);
    user.click("Add");
    assert_eq!(user.asked(), [click("add")]);
    user.answer(Ok(Value::Null));
    assert_eq!(user.field("Draft"), "x");
    assert_eq!(failed(&mut user).as_deref(), Some("No x"));
}

/// The extension keeps what it can take, so it has the beginning of a text that's too long.
#[gpui_kit::test]
fn a_text_that_was_refused_is_not_replaced_by_the_one_before(cx: &mut TestAppContext) {
    let mut user = User::new(cx, form(""));
    user.click("Draft");
    user.write("milk");
    user.show(form("m"));
    assert_eq!(user.answer(Ok(Value::Null)), change("draft", "m"));
    assert_eq!(user.answer(refused("Too long")), change("draft", "milk"));
    assert_eq!(user.field("Draft"), "milk");

    // It takes a while for the first letter of the next one, and refuses the rest at once.
    user.show(form(""));
    assert_eq!(user.field("Draft"), "");
    user.write("e");
    user.wait(400);
    user.write("ggs");
    let rest = user.host.answer_nth(PANEL_EVENT, 1, refused("Too long"));
    user.cx.run_until_parked();
    assert_eq!(rest["event"]["change"]["value"], "eg");
    let rest = user.host.answer_nth(PANEL_EVENT, 1, refused("Too long"));
    user.cx.run_until_parked();
    assert_eq!(rest["event"]["change"]["value"], "eggs");
    user.show(form("e"));
    assert_eq!(user.answer(Ok(Value::Null)), change("draft", "e"));
    assert_eq!(user.field("Draft"), "eggs");
}

#[gpui_kit::test]
fn a_restart_of_the_host_loses_no_text(cx: &mut TestAppContext) {
    let mut user = User::new(cx, form(""));
    user.click("Draft");
    user.write("m");
    user.click("Add");
    user.answer(Err(Failure::Unclear));
    assert_eq!(user.asked(), [change("draft", "m")]);
    user.show(form("m"));
    user.answer(Ok(Value::Null));
    // Nobody knows whether this one was done, so it's up to the user.
    assert_eq!(user.answer(Err(Failure::Unclear)), click("add"));
    assert_eq!(user.asked(), []);
    assert_eq!(user.field("Draft"), "m");
}

#[gpui_kit::test]
fn a_panel_stays_open_until_everything_has_arrived(cx: &mut TestAppContext) {
    let mut user = User::new(cx, form(""));
    let panel = user.panel.clone();
    panel.update(user.cx, |panel, cx| panel.follow(cx));
    user.click("Draft");
    user.write("mi");
    user.click("Add");
    panel.update(user.cx, |panel, _| panel.leave());
    let order = |user: &User| user.host.happened();
    assert_eq!(order(&user), [OPEN, PANEL_EVENT]);
    user.answer(Ok(Value::Null));
    user.answer(Ok(Value::Null));
    let [change, click] = [PANEL_EVENT; 2];
    assert_eq!(order(&user), [OPEN, change, change, click]);
    user.answer(Ok(Value::Null));
    assert_eq!(order(&user)[4..], [CLOSE]);

    // Whoever comes back in the meantime finds it open.
    panel.update(user.cx, |panel, cx| panel.follow(cx));
    user.write("lk");
    panel.update(user.cx, |panel, cx| {
        panel.leave();
        panel.follow(cx);
    });
    while !user.asked().is_empty() {
        user.answer(Ok(Value::Null));
    }
    let after = &order(&user)[5..];
    assert_eq!(after, [OPEN, change, change]);
}

#[gpui_kit::test]
fn whoever_says_yes_after_leaving_still_gets_it(cx: &mut TestAppContext) {
    let mut user = User::new(cx, form(""));
    let panel = user.panel.clone();
    panel.update(user.cx, |panel, cx| panel.follow(cx));
    user.click("Add");
    panel.update(user.cx, |panel, _| panel.leave());
    let question = json!({ "version": 3, "question": "Really?" });
    let error = json!({ "code": -32000, "message": "Ask first.", "data": question });
    let error = serde_json::from_value(error).unwrap();
    user.answer(Err(Failure::Refused(error)));
    assert_eq!(user.host.happened(), [OPEN, PANEL_EVENT, CLOSE]);

    // The host only takes something for a panel once it's open.
    user.host.open_slowly();
    user.wait(500);
    user.keys("tab enter");
    user.wait(1_000);
    assert_eq!(user.asked(), []);
    user.host.answer(OPEN, Ok(Value::Null));
    user.cx.run_until_parked();
    assert_eq!(user.answer(Ok(Value::Null)), click("add"));
    assert_eq!(user.host.happened()[3..], [OPEN, PANEL_EVENT, CLOSE]);
}

#[gpui_kit::test]
fn a_panel_that_is_gone_is_not_open_any_more(cx: &mut TestAppContext) {
    let user = User::new(cx, form(""));
    let door = Door::new(user.host.clone());
    let other = user.cx.update(|window, cx| {
        let channel = "x-sepulkit-panel:/todo/other/1".to_owned();
        let other = cx.new(|cx| Panel::new(channel, "todo", BTreeMap::new(), door, cx));
        other.update(cx, |panel, cx| {
            panel.follow(cx);
            // The click waits until the extension knows the choice.
            panel.choose("size", Changed::Text("large".into()), window, cx);
            panel.click("go", window, cx);
        });
        other
    });
    user.cx.run_until_parked();
    user.cx.update(|_, _| drop(other));
    user.cx.run_until_parked();
    assert_eq!(user.host.happened(), [OPEN, PANEL_EVENT, CLOSE]);
}

#[gpui_kit::test]
fn a_text_from_before_waits_for_its_field(cx: &mut TestAppContext) {
    let field =
        |value: &str| json!({ "kind": "input", "id": "name", "label": "Name", "value": value });
    let has = |text: &str| vec![("name".to_owned(), text.to_owned())];
    let mut user = User::new(cx, json!({ "kind": "text", "value": "Just a moment" }));
    user.restore(&[("name", "Half\na")]);
    assert_eq!(user.texts(), has("Half\na"));
    // It has only one line now, and the extension wants something else in there.
    user.show(field("Me"));
    assert_eq!(user.field("Name"), "Half a");
    user.show(field("Me"));
    assert_eq!(user.field("Name"), "Half a");
    assert_eq!(user.texts(), has("Half a"));

    // The next window hears twice what the user has written, and the last one counts.
    user.restore(&[("name", "Half a sentence")]);
    assert_eq!(user.field("Name"), "Half a sentence");
    user.keys("tab");
    user.keys("enter");
    user.answer(Ok(Value::Null));
    assert_eq!(user.texts(), []);
    user.show(field("Half a sentence"));
    user.restore(&[("name", "Another")]);
    user.restore(&[]);
    assert_eq!(user.field("Name"), "Half a sentence");
}

#[gpui_kit::test]
fn an_extension_that_listens_hears_a_text_from_before(cx: &mut TestAppContext) {
    let mut user = User::new(cx, json!({ "kind": "text", "value": "Just a moment" }));
    user.restore(&[("draft", "x")]);
    user.show(form(""));
    assert_eq!(user.field("Draft"), "x");
    user.cx.run_until_parked();
    assert_eq!(user.answer(refused("No x")), change("draft", "x"));
    assert_eq!(user.texts(), [("draft".to_owned(), "x".to_owned())]);
    user.click("Draft");
    user.keys("end");
    user.write("y");
    user.show(form("xy"));
    user.answer(Ok(Value::Null));
    assert_eq!((user.field("Draft"), user.texts()), ("xy".into(), vec![]));
}

#[gpui_kit::test]
fn whoever_holds_enter_sends_once(cx: &mut TestAppContext) {
    let field = json!({ "kind": "input", "id": "name", "label": "Name" });
    let mut user = User::new(cx, field);
    user.click("Name");
    user.write("Me");
    for is_held in [false, true, true, true] {
        user.cx
            .update(|window, cx| window.key_down("enter", is_held, cx));
        user.cx.run_until_parked();
        while !user.asked().is_empty() {
            user.answer(Ok(Value::Null));
        }
    }
    user.cx.update(|window, cx| window.key_up("enter", cx));
    let count = |user: &User| {
        let all = user.host.happened();
        all.iter().filter(|method| **method == PANEL_EVENT).count()
    };
    assert_eq!(count(&user), 1);
    user.keys("enter");
    user.keys("enter");
    assert_eq!(count(&user), 3);
}

#[gpui_kit::test]
fn a_field_with_more_lines_keeps_what_was_written(cx: &mut TestAppContext) {
    let field = |multiline: bool| json!({ "kind": "input", "id": "note", "label": "Note", "multiline": multiline });
    let mut user = User::new(cx, field(false));
    user.click("Note");
    user.write("Buy mlk");
    user.keys("left left");
    user.show(field(true));
    user.write("i");
    assert_eq!(user.field("Note"), "Buy milk");
    user.show(field(false));
    user.write("l");
    assert_eq!(user.field("Note"), "Buy millk");

    user.show(field(true));
    user.keys("end enter");
    user.write("eggs");
    assert_eq!(user.field("Note"), "Buy millk\neggs");
    user.show(field(false));
    assert_eq!(user.field("Note"), "Buy millk eggs");
}

#[gpui_kit::test]
fn the_keyboard_reaches_everything(cx: &mut TestAppContext) {
    let choices = json!([{ "value": "s", "label": "Small" }, { "value": "l", "label": "Large" }]);
    let tree = |size: &str| {
        json!({ "kind": "column", "children": [
            { "kind": "checkbox", "id": "on", "label": "On", "checked": false },
            { "kind": "select", "id": "size", "label": "Size", "value": size, "choices": choices },
            { "kind": "input", "id": "name", "label": "Name" },
            { "kind": "input", "id": "notes", "label": "Notes", "multiline": true },
        ] })
    };
    let mut user = User::new(cx, tree("s"));
    user.keys("tab space");
    assert_eq!(user.asked(), [change("on", true)]);
    user.answer(Ok(Value::Null));
    user.keys("tab tab");
    user.write("Me");
    user.keys("tab");
    user.write("One");
    user.keys("enter");
    user.write("two");
    assert_eq!(user.asked(), []);
    user.keys("ctrl-enter");
    let sent = |id: &str, value: &str| Did::Submit {
        id: id.into(),
        value: value.into(),
    };
    assert_eq!(user.answer(Ok(Value::Null)), sent("notes", "One\ntwo"));

    user.keys("shift-tab enter");
    assert_eq!(user.answer(Ok(Value::Null)), sent("name", "Me"));
    // Some people are faster than the pictures.
    for key in ["shift-tab", "enter"] {
        user.cx.update(|window, cx| window.press(key, cx));
    }
    user.wait(300);
    user.keys("down down enter");
    assert_eq!(user.asked(), [change("size", "l")]);
    // The user sees at once what they've chosen.
    user.cx.update(|window, cx| {
        window.render_frame(cx);
        window.find_by_label("Size: Large");
    });
    user.show(tree("l"));
    user.answer(Ok(Value::Null));
    user.keys("shift-tab space");
    assert_eq!(user.asked(), [change("on", true)]);
}

#[gpui_kit::test]
fn the_arrows_move_the_cursor_unless_only_the_extension_does(cx: &mut TestAppContext) {
    let board = |more: Value| {
        let mut board = json!({
            "kind": "board", "id": "grid", "label": "Grid", "rows": 2, "columns": 2,
            "kinds": [{}], "cells": [0, 0, 0, 0], "clicks": true, "selected": [0, 0],
        });
        board
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        board
    };
    let key = |name: &str| {
        let event = json!({ "key": { "key": name, "at": ["grid", [0, 0]] } });
        serde_json::from_value::<Did>(event).unwrap()
    };
    let mut user = User::new(cx, board(json!({ "selects": true })));
    user.keys("right");
    assert_eq!(user.answer(Ok(Value::Null)), change("grid", json!([0, 1])));

    // The keys stay with the game after a click on a row of digits.
    let digits = json!({
        "kind": "board", "id": "digits", "label": "Digits", "rows": 1, "columns": 9,
        "kinds": [{}], "cells": [0, 0, 0, 0, 0, 0, 0, 0, 0], "clicks": true,
    });
    user.has_keys = true;
    let own = change("grid", json!([1, 0]));
    for (game, told) in [("selects", own), ("fixed", key("ArrowDown"))] {
        let game = board(json!({ game: true }));
        user.show(json!({ "kind": "column", "children": [digits, game] }));
        let five = user.cx.update(|window, cx| {
            window.render_frame(cx);
            let panel = user.panel.read(cx);
            panel.place_of_cell("digits", Place(0, 4), cx).unwrap()
        });
        user.cx.update(|window, cx| window.drag(five, five, cx));
        user.keys("down");
        let clicked = json!({ "cell": { "id": "digits", "cell": [0, 4] } });
        assert_eq!(
            serde_json::to_value(user.answer(Ok(Value::Null))).unwrap(),
            clicked
        );
        assert_eq!(user.answer(Ok(Value::Null)), told);
    }

    user.show(board(json!({ "fixed": true })));
    user.keys("right 5 enter");
    assert_eq!(user.answer(Ok(Value::Null)), key("ArrowRight"));
    assert_eq!(user.answer(Ok(Value::Null)), key("5"));
    let clicked = json!({ "cell": { "id": "grid", "cell": [0, 0] } });
    assert_eq!(
        serde_json::to_value(user.answer(Ok(Value::Null))).unwrap(),
        clicked
    );
}

#[gpui_kit::test]
fn a_board_and_a_list_dont_get_in_each_others_way(cx: &mut TestAppContext) {
    let board = |id: &str, more: Value| {
        let mut board = json!({
            "kind": "board", "id": id, "label": "Days", "rows": 1, "columns": 7,
            "kinds": [{}], "cells": [0, 0, 0, 0, 0, 0, 0], "clicks": true,
        });
        board
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        board
    };
    let list = |id: &str, content: Value| {
        let row = json!({ "index": 0, "key": "run", "content": content });
        json!({ "kind": "list", "id": id, "total": 1, "rows": [row], "selectable": true })
    };
    let habits = list("habits", board("habits/run/days", json!({})));
    let mut user = User::new(cx, habits);
    // Whoever ticks a day doesn't want to open the habit.
    let day = user.cx.update(|window, cx| {
        window.render_frame(cx);
        let panel = user.panel.read(cx);
        panel
            .place_of_cell("habits/run/days", Place(0, 2), cx)
            .unwrap()
    });
    user.cx.update(|window, cx| window.drag(day, day, cx));
    user.cx.run_until_parked();
    let clicked = json!({ "cell": { "id": "habits/run/days", "cell": [0, 2] } });
    let asked = |user: &User| serde_json::to_value(user.asked()).unwrap();
    assert_eq!(asked(&user), json!([clicked]));
    user.answer(Ok(Value::Null));
    assert_eq!(asked(&user), json!([]));

    // In a game with a list below, all arrows are for the game.
    let game = board("game", json!({ "fixed": true, "selected": [0, 3] }));
    let scores = list("scores", json!({ "kind": "text", "value": "12" }));
    user.has_keys = true;
    user.show(json!({ "kind": "column", "children": [game, scores] }));
    user.keys("down");
    let down = json!({ "key": { "key": "ArrowDown", "at": ["game", [0, 3]] } });
    assert_eq!(asked(&user), json!([down]));
}

#[gpui_kit::test]
fn a_slow_click_looks_slow_and_counts_once(cx: &mut TestAppContext) {
    let mut user = User::new(cx, form(""));
    user.click("Add");
    user.click("Add");
    assert_eq!(user.asked(), [click("add")]);
    assert!(!user.is_disabled("Add"));
    user.wait(400);
    assert!(user.is_disabled("Add"));
    user.answer(Ok(Value::Null));
    assert!(!user.is_disabled("Add"));

    let problem = Failure::Strange("no idea".into());
    user.click("Add");
    user.answer(Err(problem));
    let failed = |user: &mut User| {
        let panel = &user.panel;
        let failed = panel.read_with(user.cx, |panel, _| panel.failed().map(str::to_owned));
        failed.is_some_and(|failed| failed.contains("no idea"))
    };
    assert!(failed(&mut user));
    // It's over when the user tries something else.
    user.click("Add");
    assert!(!failed(&mut user));
}

#[gpui_kit::test]
fn a_question_is_asked_in_the_name_of_the_extension(cx: &mut TestAppContext) {
    let mut user = User::new(cx, form(""));
    let question = json!({ "version": 3, "question": "Really?" });
    let refused = || {
        let error = json!({ "code": -32000, "message": "Ask first.", "data": question });
        Err(Failure::Refused(serde_json::from_value(error).unwrap()))
    };
    let is_open = |user: &mut User| user.cx.update(|window, cx| window.has_active_dialog(cx));
    user.click("Add");
    user.answer(refused());
    assert!(is_open(&mut user));
    user.keys("escape");
    user.wait(500);
    assert!(!is_open(&mut user));
    assert_eq!(user.asked(), []);

    user.click("Add");
    user.answer(refused());
    user.wait(500);
    user.keys("tab enter");
    assert_eq!(user.host.asked(PANEL_EVENT)[0]["confirmed"], question);
}

#[gpui_kit::test]
fn the_arrows_go_from_row_to_row(cx: &mut TestAppContext) {
    let rows = (0..200).map(|index| {
        let content = json!({ "kind": "text", "value": format!("Row {index}") });
        json!({ "index": index, "key": index.to_string(), "content": content })
    });
    let rows: Vec<Value> = rows.collect();
    let list = json!({ "kind": "list", "id": "l", "total": 200, "rows": rows, "selectable": true });
    let mut user = User::new(cx, list);
    let chosen = |user: &mut User| match user.answer(Ok(Value::Null)) {
        Did::Select { key, .. } => key.parse::<usize>().unwrap(),
        other => panic!("{other:?}"),
    };
    user.keys("down down enter");
    assert_eq!(chosen(&mut user), 1);
    user.keys("up space");
    assert_eq!(chosen(&mut user), 0);
    // It goes on with what's visible.
    user.keys("escape end up enter");
    assert_eq!(chosen(&mut user), 199);
    user.keys("up up enter");
    assert_eq!(chosen(&mut user), 197);
}

#[gpui_kit::test]
fn a_key_that_is_held_down_counts_once(cx: &mut TestAppContext) {
    let mut user = User::new(cx, form(""));
    user.keys("tab tab");
    user.cx.update(|window, cx| {
        window.key_down("enter", false, cx);
        window.key_down("enter", true, cx);
    });
    user.cx.run_until_parked();
    assert_eq!(user.answer(Ok(Value::Null)), click("add"));
    user.cx
        .update(|window, cx| window.key_down("enter", true, cx));
    user.cx.run_until_parked();
    assert_eq!(user.asked(), []);
    user.cx.update(|window, cx| window.key_up("enter", cx));
    // Somebody can still press it again at once.
    user.keys("enter");
    assert_eq!(user.asked(), [click("add")]);
}

#[gpui_kit::test]
fn rows_come_when_somebody_looks_at_them(cx: &mut TestAppContext) {
    let list = |start: u32| {
        let rows = (start..start + 100).map(|index| {
            let content = json!({ "kind": "text", "value": format!("Row {index}") });
            json!({ "index": index, "key": index.to_string(), "content": content })
        });
        let rows: Vec<Value> = rows.collect();
        json!({ "kind": "list", "id": "l", "total": 5_000, "rows": rows })
    };
    let mut user = User::new(cx, list(0));
    // More than one page is there, so nobody has to ask.
    user.keys("pagedown");
    assert_eq!(user.wanted_rows(), None);
    user.keys("end");
    let wanted = user.wanted_rows().unwrap();
    assert_eq!(wanted.last(), Some(&4_999));
    assert!(wanted.len() < 250 && wanted[0] < 4_900, "{}", wanted[0]);
    let answer = |user: &mut User| {
        user.host.answer(SHOW_ROWS, Ok(Value::Null));
        user.cx.run_until_parked();
    };
    let visible = |user: &mut User| {
        let panel = &user.panel;
        panel.read_with(user.cx, |panel, cx| panel.visible(cx))
    };
    let place = visible(&mut user);
    user.show(list(4_900));
    answer(&mut user);
    // The rows are where the empty ones were, and nobody asks for others.
    assert_eq!(visible(&mut user), place);
    assert_eq!(user.wanted_rows(), None);
    user.wait(60_000);
    assert_eq!(user.wanted_rows(), None);

    // Something goes wrong, and none of the rows are the ones that somebody wants.
    let mut count = 0;
    for second in 0..60 {
        user.show(list(second * 7 % 100));
        while user.wanted_rows().is_some() {
            count += 1;
            answer(&mut user);
        }
        user.wait(1_000);
    }
    assert!(count < 20, "{count}");
}
