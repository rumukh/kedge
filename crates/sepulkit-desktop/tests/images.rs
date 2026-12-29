//! Images over the whole window. Nobody sees this window, the conversation is made up, and there's no
//! host.

#[path = "../../sepulkit-transcript/examples/sample/mod.rs"]
mod sample;
#[path = "../examples/support/world.rs"]
mod world;

use std::{cell::RefCell, rc::Rc, time::Duration};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, Focusable as _, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollDelta, ScrollEvent,
    TestAppContext, VisualTestContext, Window, component::Root, point, px, size,
};
use jiff::Timestamp;
use sample::{Chat, pictures};
use sepulkit_desktop::{
    host::Host,
    key::{HostId, SessionKey},
    link::Link,
    settings::Settings,
    view::{
        self,
        commands::on_this_system,
        frame::Frame,
        hosts::Hosts,
        look::Fonts,
        viewer::{Seen, Viewer},
    },
};
use sepulkit_transcript::document::Content;
use serde_json::json;

const WIDTH: f32 = 1_000.0;
const HEIGHT: f32 = 700.0;

struct User {
    frame: Entity<Frame>,
    cx: VisualTestContext,
}

/// The user has attached three images to a prompt. The last one is damaged.
fn chat() -> Chat {
    let image = |name: &str, content: &[u8]| {
        let content = BASE64_STANDARD.encode(content);
        json!({
            "type": "resource",
            "label": name,
            "uri": format!("data:image/png;base64,{content}"),
            "contentType": "image/png",
        })
    };
    let mut chat = Chat::starting(Timestamp::now());
    chat.start(json!({
        "text": "What has changed?",
        "origin": { "kind": "user" },
        "attachments": [
            image("before.png", &pictures::window(1, 1_600, 400)),
            image("after.png", &pictures::window(2, 1_600, 400)),
            image("half.png", &pictures::window(3, 800, 400)[..500]),
        ],
    }));
    chat.say("The second one is chosen now.");
    chat.end(1_000);
    chat
}

/// The user has attached a small image, and the agent has a question.
fn asking() -> Chat {
    let mut chat = Chat::starting(Timestamp::now());
    let content = BASE64_STANDARD.encode(pictures::window(1, 200, 100));
    chat.start(json!({
        "text": "Publish this.",
        "origin": { "kind": "user" },
        "attachments": [{
            "type": "embeddedResource",
            "label": "small.png",
            "data": content,
            "contentType": "image/png",
        }],
    }));
    let id = chat.plan("shell");
    let command = json!({ "command": "git push" });
    chat.ask(&id, "Run git push", command, "Everybody gets it then.");
    chat
}

impl User {
    fn open(cx: &mut TestAppContext) -> Self {
        Self::open_with(cx, &chat())
    }

    /// Opens a conversation, and goes to its first image with the keyboard.
    fn open_with(cx: &mut TestAppContext, chat: &Chat) -> Self {
        cx.update(|cx| view::init(Settings::default(), Fonts::find(), true, cx));
        let frame = Rc::new(RefCell::new(None));
        let made = frame.clone();
        let window = cx.add_window(move |window, cx| {
            let host = Host::new(HostId::here(), Link::to_nowhere());
            let hosts = cx.new(|_| Hosts::new(host));
            let frame = cx.new(|cx| Frame::new(hosts, window, cx));
            made.replace(Some(frame.clone()));
            Root::new(frame, window, cx)
        });
        let cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(size(px(WIDTH), px(HEIGHT)));
        let frame = frame.take().expect("the window has just been opened");
        let mut user = Self { frame, cx };
        user.update(|frame, window, cx| {
            window.activate_window();
            let hosts = frame.hosts().clone();
            hosts.update(cx, |hosts, cx| {
                for update in [
                    world::connected(),
                    world::about(world::signed_in()),
                    world::models(),
                    world::sessions(1),
                    world::session("Pictures", world::details(true, 1_000)),
                    world::chat(chat),
                ] {
                    hosts.take(&HostId::here(), update, cx);
                }
            });
            let key = SessionKey::new(&HostId::here(), world::SESSION);
            frame.open(key, window, cx);
        });
        user.press("f6 home tab");
        user
    }

    fn update<R>(
        &mut self,
        work: impl FnOnce(&mut Frame, &mut Window, &mut Context<Frame>) -> R,
    ) -> R {
        let frame = self.frame.clone();
        let result = self
            .cx
            .update(|window, cx| frame.update(cx, |frame, cx| work(frame, window, cx)));
        self.settle();
        result
    }

    /// Lets everything happen that takes a moment.
    fn settle(&self) {
        for _ in 0..3 {
            self.cx.run_until_parked();
            self.cx.executor().advance_clock(Duration::from_millis(100));
        }
        self.cx.run_until_parked();
    }

    /// Presses one after the other. On a Mac, that's Cmd instead of Ctrl.
    fn press(&mut self, keys: &str) {
        for key in keys.split(' ') {
            self.cx.simulate_keystrokes(&on_this_system(key));
            self.settle();
        }
    }

    fn viewer(&self) -> Option<Entity<Viewer>> {
        let viewer = |frame: &Frame, _: &gpui_kit::App| frame.open_viewer().cloned();
        self.frame.read_with(&self.cx, viewer)
    }

    /// What the user sees of the large image.
    #[track_caller]
    fn seen(&mut self) -> Seen {
        let viewer = self.viewer().expect("an image is large");
        self.cx
            .update(|window, cx| viewer.read(cx).seen(window, cx))
    }

    /// Where the large image is, and how large, in percent.
    #[track_caller]
    fn image(&mut self) -> (Bounds<Pixels>, i32) {
        let (bounds, factor) = self.seen().image.expect("the image can be seen");
        (bounds, (factor * 100.0).round() as i32)
    }

    fn click(&mut self, position: Point<Pixels>, count: usize) {
        self.click_with(MouseButton::Left, position, count);
    }

    fn click_with(&mut self, button: MouseButton, position: Point<Pixels>, count: usize) {
        self.push(button, position, count);
        self.release(button, position, count);
    }

    fn push(&mut self, button: MouseButton, position: Point<Pixels>, count: usize) {
        self.cx.simulate_event(MouseDownEvent {
            position,
            modifiers: Modifiers::default(),
            button,
            click_count: count,
            first_mouse: false,
        });
        self.settle();
    }

    fn release(&mut self, button: MouseButton, position: Point<Pixels>, count: usize) {
        self.cx.simulate_event(MouseUpEvent {
            position,
            modifiers: Modifiers::default(),
            button,
            click_count: count,
        });
        self.settle();
    }

    fn drag(&mut self, from: Point<Pixels>, by: Point<Pixels>) {
        self.push(MouseButton::Left, from, 1);
        for step in 1..=4 {
            self.cx.simulate_event(MouseMoveEvent {
                position: from + by * (step as f32 / 4.0),
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            });
        }
        self.release(MouseButton::Left, from + by, 1);
    }

    fn turn_wheel(&mut self, position: Point<Pixels>, lines: f32) {
        self.cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Lines(point(0.0, lines)),
            ..ScrollEvent::default()
        });
        self.settle();
    }

    /// Whether the user has answered the question.
    fn has_answered(&mut self) -> bool {
        self.update(|frame, _, cx| {
            let pane = frame.pane().expect("the session is open").read(cx);
            let transcript = pane.transcript().expect("the chat is there").read(cx);
            let mut rows = transcript.document().rows().iter();
            rows.any(|row| match &*row.content {
                Content::Choice(choice) => choice.answer.is_some(),
                _ => false,
            })
        })
    }

    fn is_in_transcript(&mut self) -> bool {
        self.update(|frame, window, cx| {
            let pane = frame.pane().expect("the session is open").read(cx);
            let transcript = pane.transcript().expect("the chat is there");
            transcript.focus_handle(cx).contains_focused(window, cx)
        })
    }

    fn draft(&mut self) -> String {
        self.update(|frame, _, cx| {
            let pane = frame.pane().expect("the session is open").read(cx);
            pane.editor.read(cx).draft().prompt().plain_text()
        })
    }
}

/// In the middle of the window, and beside every image.
const MIDDLE: Point<Pixels> = point(px(WIDTH / 2.0), px(HEIGHT / 2.0));
const BESIDE: Point<Pixels> = point(px(WIDTH / 2.0), px(HEIGHT - 5.0));

#[gpui_kit::test]
fn an_image_is_large_until_the_user_goes_back(cx: &mut TestAppContext) {
    let mut user = User::open(cx);
    assert!(user.viewer().is_none());
    user.press("enter");
    let seen = user.seen();
    assert!(seen.is_whole);
    let label = "before.png, 1 of 3 · 1600 × 400 · ";
    assert!(seen.label.starts_with(label), "{}", seen.label);
    // It's as wide as there's space between the buttons at the sides. This screen has two pixels for
    // one of the window.
    let (bounds, percent) = user.image();
    assert_eq!(percent, 111);
    assert!((bounds.center().x - px(WIDTH / 2.0)).abs() < px(1.0));
    assert!(bounds.left() > px(40.0) && bounds.top() > px(40.0));

    // Whoever writes now doesn't write into a prompt that they can't see.
    assert!(!user.is_in_transcript());
    user.press("a b");
    user.press("escape");
    assert!(user.viewer().is_none());
    assert_eq!(user.draft(), "");
    // And Enter shows the same image again.
    assert!(user.is_in_transcript());
    user.press("enter");
    assert!(user.seen().label.starts_with("before.png"));
}

#[gpui_kit::test]
fn all_of_it_works_with_keys(cx: &mut TestAppContext) {
    let mut user = User::open(cx);
    user.press("enter right");
    assert!(user.seen().label.starts_with("after.png, 2 of 3"));
    user.press("right");
    let seen = user.seen();
    assert_eq!(seen.image, None);
    let says = "half.png, 3 of 3 · 500 bytes, This picture is damaged.";
    assert_eq!(seen.label, says);
    // There's nothing after the last one, and nothing to zoom.
    user.press("right + 1");
    assert_eq!(user.seen(), seen);
    user.press("home");
    assert!(user.seen().label.starts_with("before.png"));

    let (whole, _) = user.image();
    user.press("+");
    assert_eq!(user.image().1, 139);
    user.press("-");
    assert_eq!(user.image(), (whole, 111));
    user.press("ctrl-1");
    assert_eq!(user.image().1, 100);
    // As long as something is hidden, arrows show that, and not another image.
    user.press("0 + +");
    let (before, _) = user.image();
    assert!(before.left() < px(0.0));
    user.press("right");
    let (after, _) = user.image();
    assert_eq!(after.top(), before.top());
    assert!(after.left() < before.left());
    // The next image has the same size, so the user sees the same part of it.
    user.press("pagedown");
    assert!(user.seen().label.starts_with("after.png"));
    assert_eq!(user.image().0, after);
    user.press("0");
    assert_eq!(user.image().0, whole);
}

#[gpui_kit::test]
fn all_of_it_works_with_the_mouse(cx: &mut TestAppContext) {
    let mut user = User::open(cx);
    user.press("enter");
    let whole = user.image();
    // People double-click by habit. The second click comes when the image is large already.
    user.click(MIDDLE, 2);
    assert_eq!(user.image(), whole);
    user.click(BESIDE, 2);
    assert_eq!(user.image(), whole);

    user.click(MIDDLE, 1);
    user.click(MIDDLE, 2);
    assert_eq!(user.image().1, 100);
    user.click(MIDDLE, 1);
    user.click(MIDDLE, 2);
    assert_eq!(user.image(), whole);

    // What's below the mouse stays there.
    let at = point(whole.0.left() + whole.0.size.width * 0.25, MIDDLE.y);
    for _ in 0..4 {
        user.turn_wheel(at, 3.0);
    }
    let (bounds, percent) = user.image();
    assert_eq!(percent, 271);
    let share = (at.x - bounds.left()) / bounds.size.width;
    assert!((share - 0.25).abs() < 0.01, "{share}");
    user.drag(MIDDLE, point(px(-60.0), px(0.0)));
    assert_eq!(user.image().0.left(), bounds.left() - px(60.0));
    // Only a click closes it, and only beside the image.
    user.click(MIDDLE, 1);
    user.drag(BESIDE, point(px(0.0), px(-90.0)));
    assert!(user.viewer().is_some());
    user.click(BESIDE, 1);
    assert!(user.viewer().is_none());
}

#[gpui_kit::test]
fn a_copied_image_can_go_into_a_prompt(cx: &mut TestAppContext) {
    let mut user = User::open(cx);
    user.press("enter");
    user.click_with(MouseButton::Right, MIDDLE, 1);
    // The first Escape is for the menu.
    user.press("escape");
    assert!(user.viewer().is_some());
    user.click_with(MouseButton::Right, MIDDLE, 1);
    user.press("down enter");
    assert_eq!(user.seen().said, "copied");
    let wait = |user: &User| {
        user.cx.executor().advance_clock(Duration::from_secs(3));
        user.settle();
    };
    wait(&user);
    assert_eq!(user.seen().said, "");
    // The key is written out here, so that it's surely the one that people know from their system.
    let copy = match cfg!(target_os = "macos") {
        true => "cmd-c",
        false => "ctrl-c",
    };
    user.cx.simulate_keystrokes(copy);
    assert_eq!(user.seen().said, "copied");
    wait(&user);
    // Nothing happens with one that nobody can see.
    user.press("end ctrl-c");
    assert_eq!(user.seen().said, "");
    user.press("escape f6 ctrl-v");
    let images = user.update(|frame, _, cx| {
        let pane = frame.pane().expect("the session is open").read(cx);
        let mut draft = pane.editor.read(cx).draft();
        let sizes = draft.images_mut().map(|image| (image.width, image.height));
        sizes.collect::<Vec<_>>()
    });
    assert_eq!(images, [(1_600, 400)]);
}

#[gpui_kit::test]
fn what_is_below_an_image_comes_back_before_anything_happens_to_it(cx: &mut TestAppContext) {
    let mut user = User::open(cx);
    // All commands, the search in the list, another name for the session, and a new session.
    for key in ["f1", "ctrl-k", "f2", "ctrl-n"] {
        user.press("enter");
        assert!(user.viewer().is_some(), "{key}");
        user.press(key);
        assert!(user.viewer().is_none(), "{key}");
        if key != "ctrl-n" {
            assert!(!user.is_in_transcript(), "{key}");
            user.press("escape f6 home tab");
        }
    }
    let is_new = user.update(|frame, _, cx| frame.pane().unwrap().read(cx).is_new());
    assert!(is_new);
    // Sepulkit has these keys for the size of the text as well, but here, they're about the image.
    user.press("ctrl-tab f6 home tab enter ctrl-=");
    assert_eq!(user.image().1, 139);
}

#[gpui_kit::test]
fn nobody_allows_something_that_an_image_covers(cx: &mut TestAppContext) {
    let mut user = User::open_with(cx, &asking());
    // All of it is visible at once, so there's no button to the end above the question either.
    user.cx.simulate_resize(size(px(WIDTH), px(1_000.0)));
    let wait = |user: &User| {
        user.cx.executor().advance_clock(Duration::from_secs(3));
        user.settle();
    };
    wait(&user);
    let image = user.cx.debug_bounds("image 0").expect("it's visible");
    user.click(image.center(), 1);
    assert!(user.seen().label.starts_with("small.png"));
    wait(&user);
    user.press("alt-y");
    assert!(user.viewer().is_none());
    assert!(!user.has_answered());
    // The question is there again, so the same key counts.
    wait(&user);
    user.press("alt-y");
    assert!(user.has_answered());
}
