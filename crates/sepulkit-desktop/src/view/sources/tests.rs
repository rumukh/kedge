//! The page without a real window or a host.

use std::sync::{Arc, Mutex};

use gpui_kit::{
    Empty, TestAppContext, VisualTestContext,
    component::Root,
    px, size,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use sepulkit_panels::door;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::*;
use crate::{
    link::{Connection, Link, Update},
    settings::Settings,
    view::{self, look::Fonts},
};

const KEY: &str = "sk-ant-madeup-0123456789";

type Answer = Result<Value, Failure>;

/// A host that answers once the test says what. A key must only go over the connection that's there. Otherwise, it
/// would wait in the window, and go out hours later.
#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Vec<Asked>>>);

type Asked = (&'static str, Value, oneshot::Sender<Answer>);

impl door::Host for Fake {
    fn request(&self, method: &'static str, _: Value) -> BoxFuture<'static, Answer> {
        unreachable!("{method} waits for a connection")
    }

    fn request_now(&self, method: &'static str, params: Value) -> BoxFuture<'static, Answer> {
        let fake = self.clone();
        Box::pin(async move {
            let (answer, answered) = oneshot::channel();
            fake.0.lock().unwrap().push((method, params, answer));
            answered.await.unwrap_or(Err(Failure::Closed))
        })
    }

    fn subscribe(&self, _: String) -> BoxFuture<'static, Result<(), Failure>> {
        unreachable!("there's nothing to follow")
    }

    fn unsubscribe(&self, _: &str) {}
}

struct Nothing;

impl Render for Nothing {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

struct User<'a> {
    host: Fake,
    hosts: Entity<Hosts>,
    page: Entity<KeyEntry>,
    cx: &'a mut VisualTestContext,
}

fn about(sources: &[&str]) -> Update {
    let keys = json!({ "address": "https://example.com/keys", "advice": "Set a limit." });
    let offers = [("anthropic", "Anthropic"), ("openrouter", "OpenRouter")];
    let is_known = |id: &str| sources.contains(&id);
    let sources = offers
        .iter()
        .filter(|(id, _)| is_known(id))
        .map(|(id, name)| json!({ "id": id, "name": name, "models": 2, "keys": keys }));
    let sources: Vec<_> = sources.collect();
    let offers = offers
        .iter()
        .filter(|(id, _)| !is_known(id))
        .map(|(id, name)| json!({ "id": id, "name": name, "about": "models", "keys": keys }));
    let about = json!({
        "instance": "018f0000-0000-7000-8000-000000000000", "version": "1", "process": 1,
        "signIn": { "state": "unknown" }, "trustedFolders": [],
        "sources": sources, "offers": offers.collect::<Vec<_>>(),
    });
    Update::About(serde_json::from_value(about).unwrap())
}

impl<'a> User<'a> {
    fn new(cx: &'a mut TestAppContext, sources: &[&str], source: Option<&str>) -> Self {
        cx.update(|cx| view::init(Settings::default(), Fonts::find(), true, cx));
        let mut there = Host::new(HostId::here(), Link::to_nowhere());
        there.take(Update::Connection(Connection::Connected {
            restarted: false,
        }));
        there.take(about(sources));
        let hosts = cx.new(|_| Hosts::new(there));
        let (_, cx) = cx.add_window_view(|window, cx| {
            let nothing = cx.new(|_| Nothing);
            Root::new(nothing, window, cx)
        });
        cx.simulate_resize(size(px(900.0), px(700.0)));
        let host = Fake::default();
        let wanted = EnterKey {
            host: HostId::here(),
            source: source.map(str::to_owned),
        };
        let page = cx.update(|window, cx| {
            enter_through(Door::new(host.clone()), &hosts, &wanted, window, cx)
        });
        cx.run_until_parked();
        Self {
            host,
            hosts,
            page,
            cx,
        }
    }

    fn press(&mut self, key: &str) {
        self.cx.update(|window, cx| {
            window.render_frame(cx);
            window.press(key, cx);
        });
        self.cx.run_until_parked();
    }

    fn write(&mut self, text: &str) {
        self.cx.update(|window, cx| {
            window.render_frame(cx);
            window.input(text, cx);
        });
        self.cx.run_until_parked();
    }

    fn click(&mut self, button: &'static str) {
        self.cx.update(|window, cx| {
            window.render_frame(cx);
            window.click(button, cx);
        });
        self.cx.run_until_parked();
    }

    /// The only request that's open.
    fn answer(&mut self, method: &str, answer: Answer) -> Value {
        let (asked, params, sender) = {
            let mut open = self.host.0.lock().unwrap();
            assert_eq!(open.len(), 1, "one after the other");
            open.remove(0)
        };
        assert_eq!(asked, method);
        let _ = sender.send(answer);
        self.cx.run_until_parked();
        params
    }

    fn is_asking(&self) -> bool {
        !self.host.0.lock().unwrap().is_empty()
    }

    fn step(&mut self) -> Step {
        self.page.read_with(self.cx, |page, _| page.step.clone())
    }

    fn field(&mut self) -> String {
        let field = |page: &KeyEntry, cx: &App| page.field.read(cx).value().to_string();
        self.page.read_with(self.cx, field)
    }

    fn is_open(&mut self) -> bool {
        self.cx.update(|window, cx| window.has_active_dialog(cx))
    }

    /// Everything that a screen reader gets, and the clipboard.
    fn everything_outside(&mut self) -> String {
        self.cx.update(|window, cx| {
            window.render_frame(cx);
            let copied = cx.read_from_clipboard().and_then(|it| it.text());
            format!("{:?} {copied:?}", window.elements())
        })
    }
}

fn refused(message: &str) -> Answer {
    let problem = json!({ "code": -32602, "message": message });
    Err(Failure::Refused(serde_json::from_value(problem).unwrap()))
}

fn added() -> Answer {
    Ok(json!({ "id": "anthropic", "name": "Anthropic", "models": 2 }))
}

fn works() -> Answer {
    Ok(json!({ "model": "Claude Haiku 5.5", "millis": 1200 }))
}

/// Each time, it goes to the host, and then the window has nothing of it any more. That's also so if the host doesn't
/// want it.
#[gpui_kit::test]
fn a_key_leaves_the_window_once_it_is_sent(cx: &mut TestAppContext) {
    let mut user = User::new(cx, &[], Some("anthropic"));
    user.press("enter");
    assert!(!user.is_asking() && user.is_open(), "there's no key yet");

    user.write(&format!(" {KEY}\n"));
    user.press("ctrl-a");
    user.press("ctrl-c");
    user.press("ctrl-x");
    let outside = user.everything_outside();
    assert!(outside.contains("Your key for Anthropic"), "{outside}");
    assert!(!outside.contains("madeup"), "{outside}");

    user.press("enter");
    assert_eq!((user.step(), user.field()), (Step::Asks, String::new()));
    user.press("enter");
    let problem = "Anthropic doesn't accept this key.";
    let asked = user.answer(ADD_SOURCE, refused(problem));
    assert_eq!(asked["key"], KEY);
    assert_eq!(asked["source"], "anthropic");
    assert_eq!(user.step(), Step::Enter(Some(problem.into())));
    for undo in ["ctrl-z", "ctrl-shift-z", "ctrl-v"] {
        user.press(undo);
        assert_eq!(user.field(), "", "{undo}");
    }

    // The field has the keys again, so the next one can go there at once.
    user.write("sk-ant-another");
    user.press("enter");
    assert_eq!(user.answer(ADD_SOURCE, added())["key"], "sk-ant-another");
    assert_eq!((user.step(), user.field()), (Step::Tries, String::new()));
    user.press("enter");
    assert!(user.is_open(), "it isn't over yet");
    let asked = user.answer(TRY_SOURCE, works());
    assert_eq!(asked["source"], "anthropic");
    let Step::Tried(Ok(works)) = user.step() else {
        panic!("{:?}", user.step());
    };
    assert!(works.starts_with("It works: Claude Haiku 5.5"), "{works}");
    assert!(!user.is_asking());
    user.press("enter");
    assert!(!user.is_open());
}

#[gpui_kit::test]
fn what_does_not_work_can_be_tried_again_or_gets_another_key(cx: &mut TestAppContext) {
    let mut user = User::new(cx, &[], None);
    user.click("choose-anthropic");
    user.write(KEY);
    user.click("save-key");
    user.answer(ADD_SOURCE, added());
    user.hosts.update(user.cx, |hosts, cx| {
        hosts.take(&HostId::here(), about(&["anthropic"]), cx);
    });
    let problem = "There's no credit left at Anthropic.";
    user.answer(TRY_SOURCE, refused(problem));
    assert_eq!(user.step(), Step::Tried(Err(problem.into())));
    user.click("try-again");
    assert_eq!(user.step(), Step::Tries);
    user.answer(TRY_SOURCE, Err(Failure::Closed));
    assert!(matches!(user.step(), Step::Tried(Err(_))));

    user.click("other-key");
    assert_eq!(user.step(), Step::Enter(None));
    // It's in the place of the last one now, and the page says so.
    let is_new = |page: &KeyEntry, _: &App| page.company.as_ref().unwrap().about.is_some();
    assert!(!user.page.read_with(user.cx, is_new));
    user.write("sk-ant-another");
    user.press("enter");
    assert_eq!(user.answer(ADD_SOURCE, added())["key"], "sk-ant-another");
    user.answer(TRY_SOURCE, works());
    user.click("done");
    assert!(!user.is_open());
}
