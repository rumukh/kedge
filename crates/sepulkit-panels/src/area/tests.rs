//! Which panels open by themselves, without a real window or a host.

use gpui_kit::{
    AppContext as _, Entity, TestAppContext, VisualTestContext,
    component::{self, Root},
};
use sepulkit_link::extensions::{ExtensionsState, Suggested};
use serde_json::json;

use super::{Area, Place};
use crate::{door::Door, extensions::Extensions, fake::Fake, reader::Update};

struct User<'a> {
    extensions: Entity<Extensions>,
    area: Entity<Area>,
    cx: &'a mut VisualTestContext,
}

impl<'a> User<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        cx.update(|cx| {
            component::init(cx);
            sepulkit_transcript::view::init(cx);
        });
        let door = Door::new(Fake::default());
        let extensions = cx.new(|cx| Extensions::new(door, false, cx));
        let mut area = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let there = cx.new(|cx| Area::new(extensions.clone(), window, cx));
            area = Some(there.clone());
            Root::new(there, window, cx)
        });
        let mut user = Self {
            extensions,
            area: area.unwrap(),
            cx,
        };
        user.has(&[]);
        user
    }

    /// The host has these extensions now, each with the panel `main`, by the session that made it.
    fn has(&mut self, extensions: &[(&str, &str)]) {
        let extensions = extensions.iter().map(|(name, session)| {
            json!({
                "manifest": {
                    "name": name,
                    "description": "Shows something.",
                    "panels": [{ "name": "main", "title": name }],
                },
                "version": 1,
                "newest": 1,
                "status": "on",
                "author": { "session": session },
            })
        });
        let state = json!({ "extensions": extensions.collect::<Vec<_>>() });
        let state: ExtensionsState = serde_json::from_value(state).unwrap();
        self.hear(&Update::Extensions(state));
    }

    fn hear(&mut self, update: &Update) {
        self.extensions
            .update(self.cx, |extensions, cx| extensions.take(update, cx));
        self.cx.run_until_parked();
    }

    fn go_to(&mut self, session: &str) {
        self.area.update_in(self.cx, |area, window, cx| {
            let place = Place {
                session: Some(session),
                extensions: &self.extensions,
                obstacle: None,
            };
            area.set_place(place, window, cx);
        });
        self.cx.run_until_parked();
    }

    /// The extension whose panel is on top.
    fn sees(&mut self) -> Option<String> {
        self.area
            .update(self.cx, |area, cx| Some(area.current(cx)?.extension))
    }
}

#[gpui_kit::test]
fn a_new_panel_opens_where_somebody_has_asked_for_it(cx: &mut TestAppContext) {
    let mut user = User::new(cx);
    user.go_to("a");
    user.has(&[("chess", "a")]);
    assert_eq!(user.sees().as_deref(), Some("chess"));

    // The user does something else until this one is ready.
    user.has(&[("chess", "a"), ("sudoku", "b"), ("clock", "c")]);
    assert_eq!(user.sees().as_deref(), Some("chess"));
    user.go_to("b");
    assert_eq!(user.sees().as_deref(), Some("sudoku"));

    // It only comes by itself once.
    user.go_to("a");
    let show = |panel: &str| {
        Update::Suggested(Suggested {
            session: "ahp-session:/a".into(),
            extension: panel.into(),
            panel: Some("main".into()),
            theme: None,
        })
    };
    user.hear(&show("chess"));
    assert_eq!(user.sees().as_deref(), Some("chess"));
    user.go_to("b");
    assert_eq!(user.sees().as_deref(), Some("chess"));
    user.go_to("c");
    assert_eq!(user.sees().as_deref(), Some("clock"));
}

#[gpui_kit::test]
fn a_panel_of_another_device_waits_there(cx: &mut TestAppContext) {
    let mut user = User::new(cx);
    user.go_to("a");
    let here = user.extensions.clone();
    let door = Door::new(Fake::default());
    let there = user.cx.new(|cx| Extensions::new(door, false, cx));
    let area = user.area.clone();
    let heard = user.cx.update(|_, cx| {
        cx.subscribe(&there, move |there, news, cx| {
            area.update(cx, |area, cx| area.hear_of_others(&there, news, cx));
        })
    });
    user.extensions = there;
    user.has(&[]);
    user.has(&[("tuner", "b")]);
    assert_eq!(user.sees(), None);
    // The user goes to a session of that device.
    user.go_to("b");
    assert_eq!(user.sees().as_deref(), Some("tuner"));
    user.extensions = here;
    user.go_to("a");
    assert_eq!(user.sees(), None);
    drop(heard);
}
