//! What the user does in a panel, without a real window or a host. The test decides when the
//! extension answers.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::future::BoxFuture;
use gpui_kit::{
    AppContext as _, Context, Entity, Focusable as _, IntoElement, ParentElement as _, Render,
    Styled as _, TestAppContext, VisualTestContext, Window,
    component::{self, Root, WindowExt as _},
    div, px, size,
    test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _},
};
use kedge_link::{
    client::Failure,
    extensions::{Event as Did, PANEL_EVENT, PanelEvent, SHOW_ROWS, ShowRows, parts::Part},
};
use kedge_transcript::parts::Sheet;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::Panel;
use crate::{
    door::{Door, Host},
    reader::Shown,
};

type Answer = Result<Value, Failure>;

struct Asked {
    method: &'static str,
    params: Value,
    answer: oneshot::Sender<Answer>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Vec<Asked>>>);

impl Host for Fake {
    fn request(&self, method: &'static str, params: Value) -> BoxFuture<'static, Answer> {
        let (answer, answered) = oneshot::channel();
        self.0.lock().unwrap().push(Asked {
            method,
            params,
            answer,
        });
        Box::pin(async move { answered.await.unwrap_or(Err(Failure::Closed)) })
    }

    fn subscribe(&self, _: String) -> BoxFuture<'static, Result<(), Failure>> {
        Box::pin(async { Ok(()) })
    }

    fn unsubscribe(&self, _: &str) {}
}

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
    cx: &'a mut VisualTestContext,
}

impl<'a> User<'a> {
    fn new(cx: &'a mut TestAppContext, tree: Value) -> Self {
        cx.update(|cx| {
            component::init(cx);
            kedge_transcript::view::init(cx);
        });
        let host = Fake::default();
        let door = Door::new(host.clone());
        let mut shown = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let channel = "x-kedge-panel:/todo/todos/1".to_owned();
            let panel = cx.new(|cx| Panel::new(channel, "todo", door, cx));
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

    /// What's on its way to the extension.
    fn asked(&self) -> Vec<Did> {
        let asked = self.host.0.lock().unwrap();
        let events = asked.iter().filter(|asked| asked.method == PANEL_EVENT);
        let events = events.map(|asked| {
            let event: PanelEvent = serde_json::from_value(asked.params.clone()).unwrap();
            event.event
        });
        events.collect()
    }

    /// The extension is done with the first of these.
    fn answer(&mut self, answer: Answer) -> Did {
        let asked = {
            let mut asked = self.host.0.lock().unwrap();
            let place = asked.iter().position(|asked| asked.method == PANEL_EVENT);
            asked.remove(place.expect("nobody has asked"))
        };
        let event: PanelEvent = serde_json::from_value(asked.params).unwrap();
        let _ = asked.answer.send(answer);
        self.cx.run_until_parked();
        event.event
    }

    /// The rows of lists that somebody wants to see.
    fn wanted_rows(&self) -> Option<Vec<u32>> {
        let asked = self.host.0.lock().unwrap();
        let mut rows = asked.iter().filter(|asked| asked.method == SHOW_ROWS);
        let last = rows.next_back()?;
        let wanted: ShowRows = serde_json::from_value(last.params.clone()).unwrap();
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
    let confirmed = {
        let asked = user.host.0.lock().unwrap();
        asked[0].params["confirmed"].clone()
    };
    assert_eq!(confirmed, question);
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
        let asked = user.host.0.lock().unwrap().remove(0);
        asked.answer.send(Ok(Value::Null)).unwrap();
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
