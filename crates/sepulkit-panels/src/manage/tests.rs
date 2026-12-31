//! The page without a real window or a host.

use gpui_kit::{
    AppContext as _, Context, Empty, Entity, IntoElement, Render, TestAppContext,
    VisualTestContext, Window,
    component::{self, Root},
    px, size,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use sepulkit_link::{
    client::Failure,
    extensions::{
        CHANGE_EXTENSION, EXTENSION_SOURCE, EXTENSION_VERSIONS, ExtensionsState, Manifest,
        PanelSpec, SET_SECRET, Theme, ToolSpec,
    },
};
use serde_json::{Value, json};

use super::{describe_additions, open};
use crate::{
    door::Door,
    extensions::Extensions,
    fake::{Answer, Fake},
    reader::Update,
};

#[test]
fn what_an_extension_adds_is_one_sentence() {
    let mut manifest = Manifest::default();
    assert_eq!(describe_additions(&manifest), None);
    manifest.panels = vec![PanelSpec::default()];
    assert_eq!(describe_additions(&manifest).unwrap(), "It adds a panel.");
    manifest.tools = vec![ToolSpec::default(); 2];
    manifest.themes = vec![Theme::default()];
    assert_eq!(
        describe_additions(&manifest).unwrap(),
        "It adds 2 tools, a panel and a theme."
    );
}

struct Nothing;

impl Render for Nothing {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// Looks at the page of the extension `vault`.
struct User<'a> {
    host: Fake,
    extensions: Entity<Extensions>,
    cx: &'a mut VisualTestContext,
}

impl<'a> User<'a> {
    fn new(cx: &'a mut TestAppContext, server: &str, version: u32) -> Self {
        cx.update(|cx| {
            component::init(cx);
            sepulkit_transcript::view::init(cx);
        });
        let host = Fake::default();
        let door = Door::new(host.clone());
        let extensions = cx.new(|cx| Extensions::new(door, false, cx));
        let (_, cx) = cx.add_window_view(|window, cx| {
            let nothing = cx.new(|_| Nothing);
            Root::new(nothing, window, cx)
        });
        cx.simulate_resize(size(px(900.0), px(900.0)));
        let mut user = Self {
            host,
            extensions,
            cx,
        };
        user.change(server, version);
        user.cx.update(|window, cx| {
            open(&user.extensions, Some("vault"), None, window, cx);
        });
        user.cx.run_until_parked();
        user
    }

    /// This is what counts on the host now.
    fn change(&mut self, server: &str, version: u32) {
        let state = json!({ "extensions": [{
            "manifest": {
                "name": "vault",
                "description": "Knows what is in the vault.",
                "needs": { "secrets": [{ "name": "KEY", "server": server, "why": "Asks" }] },
            },
            "version": version,
            "newest": version,
            "status": "on",
            "missingSecrets": ["KEY"],
        }] });
        let state: ExtensionsState = serde_json::from_value(state).unwrap();
        self.extensions.update(self.cx, |extensions, cx| {
            extensions.take(&Update::Extensions(state), cx);
        });
        self.cx.run_until_parked();
    }

    fn click(&mut self, label: &str) {
        self.cx.update(|window, cx| {
            window.render_frame(cx);
            let place = window.find_by_label(label).bounds().center();
            window.drag(place, place, cx);
        });
        self.cx.run_until_parked();
    }

    fn press(&mut self, button: &'static str) {
        self.cx.update(|window, cx| {
            window.render_frame(cx);
            let place = window.find(button).bounds().center();
            window.drag(place, place, cx);
        });
        self.cx.run_until_parked();
    }

    fn write(&mut self, text: &str) {
        self.cx.update(|window, cx| window.input(text, cx));
        self.cx.run_until_parked();
    }

    fn enter(&mut self) {
        self.cx.update(|window, cx| window.press("enter", cx));
        self.cx.run_until_parked();
    }

    fn answer(&mut self, method: &str, answer: Answer) -> Value {
        let asked = self.host.answer(method, answer);
        self.cx.run_until_parked();
        asked
    }

    /// How often this is on the page.
    fn count(&mut self, label: &str) -> usize {
        self.cx.update(|window, cx| {
            window.render_frame(cx);
            window.find_all_by_label(label).len()
        })
    }
}

#[gpui_kit::test]
fn a_secret_only_goes_where_the_user_has_seen_it_going(cx: &mut TestAppContext) {
    let mut user = User::new(cx, "vault.example", 1);
    user.click("KEY");
    user.write("open sesame");
    // An agent has just published another version.
    user.change("elsewhere.example", 2);
    user.click("Save");
    assert_eq!(user.host.asked(SET_SECRET), [] as [Value; 0]);

    user.click("KEY");
    user.write("please");
    user.enter();
    let asked = user.answer(SET_SECRET, Ok(Value::Null));
    assert_eq!(asked["value"], "please");
    assert_eq!(asked["server"], "elsewhere.example");
    // It's saved, so it isn't there any more.
    user.enter();
    assert_eq!(user.host.asked(SET_SECRET), [] as [Value; 0]);

    // While one is being saved, the user enters another one.
    user.write("one");
    user.enter();
    user.write("two");
    assert_eq!(user.answer(SET_SECRET, Ok(Value::Null))["value"], "one");
    user.enter();
    assert_eq!(
        user.answer(SET_SECRET, Err(Failure::Closed))["value"],
        "onetwo"
    );
    user.enter();
    assert_eq!(user.host.asked(SET_SECRET)[0]["value"], "onetwo");
}

/// The changes are below the versions, so the page goes there.
#[gpui_kit::test]
fn the_way_back_is_always_in_sight(cx: &mut TestAppContext) {
    let mut user = User::new(cx, "vault.example", 2);
    user.cx.simulate_resize(size(px(900.0), px(420.0)));
    let versions = json!({ "versions": [{ "number": 2, "follows": 1 }, { "number": 1 }] });
    user.answer(EXTENSION_VERSIONS, Ok(versions));
    user.press("changes-2");
    for source in ["one\n", "two\n"] {
        let code = json!({ "source": source, "path": "vault.ts" });
        user.answer(EXTENSION_SOURCE, Ok(code));
    }
    let is_in_sight = |user: &mut User, button: &'static str| {
        user.cx.update(|window, cx| {
            window.render_frame(cx);
            window.find(button).visible()
        })
    };
    assert!(!is_in_sight(&mut user, "changes-2"));
    assert!(is_in_sight(&mut user, "all-extensions"));
    assert!(is_in_sight(&mut user, "switch-vault"));
    user.press("all-extensions");
    assert!(is_in_sight(&mut user, "about-vault"));
}

#[gpui_kit::test]
fn going_back_is_about_what_the_page_shows(cx: &mut TestAppContext) {
    let mut user = User::new(cx, "vault.example", 3);
    let versions = json!({ "versions": [
        { "number": 3, "follows": 1 },
        { "number": 2, "follows": 1, "broken": "It has stopped." },
        { "number": 1 },
    ] });
    user.answer(EXTENSION_VERSIONS, Ok(versions));
    // Nothing was there before the first one, and the second one doesn't work.
    assert_eq!(user.count("Changes"), 2);
    assert_eq!(user.count("Use this one"), 1);
    user.press("changes-3");
    let sources = user.host.asked(EXTENSION_SOURCE);
    let sources: Vec<&Value> = sources.iter().map(|asked| &asked["version"]).collect();
    assert_eq!(sources, [1, 3]);

    user.press("use-3");
    let undo = user.answer(CHANGE_EXTENSION, Err(Failure::Closed));
    assert_eq!(
        (&undo["change"], &undo["seen"]),
        (&json!("undo"), &json!(3))
    );
}
