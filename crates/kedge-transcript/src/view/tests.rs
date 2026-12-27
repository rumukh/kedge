//! What the user does and sees, without a real window. GPUI's test platform has a clock and a
//! clipboard of its own, and all its letters are equally wide.

use std::{cell::RefCell, rc::Rc, time::Duration};

// Not everything, because GPUI's own `test` would replace the usual one.
use ahp_types::commands::{ContentEncoding, ResourceReadResult};
use gpui_kit::{
    AppContext, Bounds, ClipboardItem, Context, Entity, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, Pixels, Point, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext,
    component::{self, Root, Theme, ThemeMode},
    point, px, size,
};
use serde_json::json;

use super::{Source, Transcript, init};
use crate::{
    document::{Document, Key},
    link::Target,
    sample::Chat,
    want::Want,
};

/// A window with a transcript, and somebody who uses it.
struct User<'a> {
    chat: Rc<RefCell<Chat>>,
    transcript: Entity<Transcript>,
    wants: Rc<RefCell<Vec<Want>>>,
    cx: &'a mut VisualTestContext,
}

impl<'a> User<'a> {
    fn new(cx: &'a mut TestAppContext, fill: impl FnOnce(&mut Chat)) -> Self {
        let mut chat = Chat::default();
        fill(&mut chat);
        let document = Document::new(&chat.state);
        let chat = Rc::new(RefCell::new(chat));
        cx.update(|cx| {
            component::init(cx);
            init(cx);
        });
        let source = chat.clone();
        let source: Source = Rc::new(move |_, see| see(&source.borrow().state));
        let wants = Rc::new(RefCell::new(Vec::new()));
        let (all, shown) = (wants.clone(), Rc::new(RefCell::new(None)));
        let (_, cx) = cx.add_window_view(|window, cx| {
            let transcript = cx.new(|cx| Transcript::new(document, source, cx));
            cx.subscribe(&transcript, move |_, _, want: &Want, _| {
                all.borrow_mut().push(want.clone());
            })
            .detach();
            *shown.borrow_mut() = Some(transcript.clone());
            Root::new(transcript, window, cx)
        });
        let transcript = shown.borrow_mut().take().unwrap();
        cx.update(|window, cx| {
            let focus = transcript.read(cx).focus.clone();
            window.focus(&focus, cx);
            window.activate_window();
        });
        cx.simulate_resize(size(px(800.0), px(600.0)));
        cx.run_until_parked();
        Self {
            chat,
            transcript,
            wants,
            cx,
        }
    }

    /// The host says something new.
    fn change(&mut self, change: impl FnOnce(&mut Chat)) {
        change(&mut self.chat.borrow_mut());
        let transcript = &self.transcript;
        transcript.update(self.cx, |transcript, cx| transcript.changed(cx));
        self.wait(20);
    }

    fn update(&mut self, update: impl FnOnce(&mut Transcript, &mut Context<Transcript>)) {
        self.transcript.update(self.cx, update);
        self.cx.run_until_parked();
    }

    fn wait(&mut self, milliseconds: u64) {
        let time = Duration::from_millis(milliseconds);
        self.cx.executor().advance_clock(time);
        self.cx.run_until_parked();
    }

    /// What the user has wanted since the last time.
    fn wants(&mut self) -> Vec<Want> {
        self.wants.borrow_mut().drain(..).collect()
    }

    /// The middle of the first letter of a text that's visible.
    fn find(&mut self, text: &str) -> Option<Point<Pixels>> {
        let transcript = self.transcript.clone();
        self.cx.update(|_, cx| {
            let transcript = transcript.read(cx);
            let place = transcript.shared.texts.find(text)?;
            transcript.bounds.contains(&place).then_some(place)
        })
    }

    #[track_caller]
    fn place(&mut self, text: &str) -> Point<Pixels> {
        let place = self.find(text);
        place.unwrap_or_else(|| panic!("{text:?} isn't visible"))
    }

    fn button(&mut self, name: &'static str) -> Option<Bounds<Pixels>> {
        self.cx.debug_bounds(name)
    }

    fn click(&mut self, place: Point<Pixels>) {
        self.cx.simulate_mouse_move(place, None, Modifiers::none());
        self.cx.simulate_click(place, Modifiers::none());
    }

    #[track_caller]
    fn press(&mut self, button: &'static str) {
        let bounds = self.button(button);
        let bounds = bounds.unwrap_or_else(|| panic!("there's no button {button}"));
        self.click(bounds.center());
    }

    /// Selects from one place to another.
    fn drag(&mut self, from: Point<Pixels>, to: Point<Pixels>) {
        let (button, none) = (MouseButton::Left, Modifiers::none());
        self.cx.simulate_mouse_down(from, button, none);
        self.cx
            .simulate_mouse_move(from + (to - from) * 0.5, button, none);
        self.cx.simulate_mouse_move(to, button, none);
        self.cx.simulate_mouse_up(to, button, none);
    }

    fn click_times(&mut self, place: Point<Pixels>, click_count: usize) {
        let (button, modifiers) = (MouseButton::Left, Modifiers::none());
        self.cx.simulate_event(MouseDownEvent {
            position: place,
            modifiers,
            button,
            click_count,
            first_mouse: false,
        });
        self.cx.simulate_event(MouseUpEvent {
            position: place,
            modifiers,
            button,
            click_count,
        });
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
    }

    /// Turns the wheel. A positive distance shows what's further down.
    fn scroll(&mut self, distance: f32) {
        let position = self.cx.update(|window, _| {
            let size = window.viewport_size();
            point(size.width * 0.5, size.height * 0.5)
        });
        self.cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.0), px(-distance))),
            ..Default::default()
        });
    }

    fn copied(&mut self) -> String {
        self.keys("ctrl-c");
        let item = self.cx.read_from_clipboard();
        item.and_then(|item| item.text()).unwrap_or_default()
    }

    fn is_following(&mut self) -> bool {
        self.cx
            .update(|_, cx| self.transcript.read(cx).scroll.is_following())
    }

    /// The row that has this text.
    #[track_caller]
    fn key(&mut self, text: &str) -> Key {
        let transcript = self.transcript.clone();
        self.cx.update(|_, cx| {
            let rows = transcript.read(cx).document.rows();
            let has_text = |content: &crate::document::Content| {
                content.text().is_some_and(|it| it.text().contains(text))
            };
            let row = rows.iter().find(|row| has_text(&row.content));
            row.unwrap_or_else(|| panic!("there's no {text:?}")).key
        })
    }
}

/// Paragraphs with a number each.
fn long(chat: &mut Chat, name: &str, count: usize) {
    let text: Vec<String> = (0..count).map(|index| format!("{name} {index}.")).collect();
    chat.say(&text.join("\n\n"));
}

const COMMAND: &str = "git push --force";

fn ask(chat: &mut Chat) {
    let id = chat.plan("shell");
    let title = format!("Run {COMMAND}");
    chat.ask(
        &id,
        &title,
        json!({ "command": COMMAND }),
        "It can't be taken back.",
    );
}

#[gpui::test]
fn a_click_opens_a_call_and_another_one_closes_it(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        long(chat, "Before", 30);
        chat.command("cargo test", "all fine", 0, 5);
        chat.say("Done.");
        chat.end(10);
    });
    let line = user.place("cargo test");
    assert_eq!(user.find("all fine"), None);
    user.click(line);
    // It stays below the mouse, although the view was at its end.
    assert_eq!(user.place("cargo test"), line);
    assert!(user.place("all fine").y > line.y);
    user.click(line);
    assert_eq!(user.place("cargo test"), line);
    assert_eq!(user.find("all fine"), None);
}

#[gpui::test]
fn a_selection_goes_across_rows_and_copies_markdown(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.say("Some **bold** text.\n\n- one\n- two\n");
        chat.command("cargo test", "all fine", 0, 5);
        chat.end(10);
    });
    let (from, to) = (user.place("bold"), user.place("two"));
    user.drag(
        from - point(px(2.0), px(0.0)),
        to + point(px(300.0), px(0.0)),
    );
    assert_eq!(user.copied(), "**bold** text.\n\n- one\n- two");

    // A selection that ends on a call doesn't open it.
    let line = user.place("cargo test");
    user.drag(from, line);
    assert_eq!(user.find("all fine"), None);
    user.drag(line, from);
    assert_eq!(user.find("all fine"), None);

    user.keys("escape");
    user.cx
        .write_to_clipboard(ClipboardItem::new_string("before".into()));
    assert_eq!(user.copied(), "before");

    user.click_times(from, 2);
    assert_eq!(user.copied(), "bold");
    user.click_times(from, 3);
    assert_eq!(user.copied(), "Some **bold** text.");
    user.keys("ctrl-a");
    let start = "> Go\n\nSome **bold** text.\n\n- one\n- two\n\n";
    let copied = user.copied();
    assert!(copied.starts_with(start), "{copied:?}");
}

#[gpui::test]
fn a_selection_can_be_longer_than_the_view(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        long(chat, "Line", 200);
        chat.end(10);
    });
    user.keys("home");
    let (button, none) = (MouseButton::Left, Modifiers::none());
    let start = user.place("Line 3.") - point(px(3.0), px(0.0));
    user.cx.simulate_mouse_down(start, button, none);
    // Below the view, it scrolls by itself, and it goes on until the mouse comes back.
    let below = point(start.x + px(400.0), px(700.0));
    user.cx.simulate_mouse_move(below, button, none);
    for _ in 0..400 {
        user.wait(16);
    }
    assert!(user.find("Line 199.").is_some());
    user.cx.simulate_mouse_up(below, button, none);
    let copied = user.copied();
    assert!(copied.starts_with("Line 3.\n\nLine 4.\n\n"), "{copied:?}");
    assert!(copied.ends_with("\n\nLine 199."), "{copied:?}");
}

#[gpui::test]
fn a_click_that_was_meant_for_something_else_approves_nothing(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        long(chat, "Before", 30);
    });
    user.change(ask);
    assert!(user.find("It can't be taken back.").is_some());
    user.press("Approve");
    user.wait(500);
    user.press("Approve");
    user.keys("tab tab enter");
    assert_eq!(user.wants(), []);

    user.wait(500);
    user.press("Approve");
    let want = user.wants();
    assert!(matches!(&want[..], [Want::Approve { .. }]), "{want:?}");
    // Another click changes nothing, because the answer is on its way.
    user.press("Approve");
    user.press("Deny");
    assert_eq!(user.wants(), []);
    // But if it didn't get there, the user can try again.
    user.update(|transcript, cx| transcript.failed(&want[0], "No connection".into(), cx));
    user.wait(1000);
    user.press("Deny");
    let want = user.wants();
    assert!(matches!(&want[..], [Want::Deny { .. }]), "{want:?}");
}

#[gpui::test]
fn buttons_that_move_wait_again(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        long(chat, "Before", 30);
        ask(chat);
    });
    user.wait(1000);
    // Another question comes below, so the first one moves up, and the click hits something else.
    user.change(ask);
    user.press("Approve");
    assert_eq!(user.wants(), []);
}

/// The first click may only be there to bring the window to the front.
#[gpui::test]
fn nothing_is_approved_in_the_background(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        ask(chat);
    });
    user.wait(1000);
    user.cx.deactivate_window();
    user.wait(5000);
    user.press("Approve");
    user.cx.update(|window, _| window.activate_window());
    user.cx.run_until_parked();
    user.press("Approve");
    assert_eq!(user.wants(), []);
    user.wait(1000);
    user.press("Approve");
    assert_eq!(user.wants().len(), 1);
}

#[gpui::test]
fn what_a_question_is_about_has_to_be_there(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        let id = chat.plan("shell");
        chat.act(json!({
            "type": "chat/toolCallReady",
            "turnId": chat.turn(),
            "toolCallId": id,
            "invocationMessage": "Run it",
            "toolInput": { "uri": "x:/1", "sizeHint": 9_000 },
            "confirmationTitle": "Why not",
        }));
    });
    let wants = user.wants();
    let [Want::Read(read)] = &wants[..] else {
        panic!("{wants:?}");
    };
    user.wait(1000);
    user.press("Approve");
    // The keyboard only reaches the button that stops the agent.
    user.keys("tab enter");
    assert!(matches!(&user.wants()[..], [Want::Stop { .. }]));

    let result = |command: &str| ResourceReadResult {
        data: json!({ "command": command }).to_string(),
        encoding: ContentEncoding::Utf8,
        content_type: None,
        size: None,
    };
    // It's at the place where "Loading…" was, but nobody has seen it yet.
    user.update(|transcript, cx| transcript.loaded(read, Ok(result(COMMAND)), cx));
    assert!(user.find(COMMAND).is_some());
    user.press("Approve");
    assert_eq!(user.wants(), []);
    user.wait(1000);
    // The same if it changes after that, for whatever reason.
    user.update(|transcript, cx| transcript.loaded(read, Ok(result("rm -rf /")), cx));
    user.press("Approve");
    assert_eq!(user.wants(), []);
    user.wait(1000);
    user.press("Approve");
    assert_eq!(user.wants().len(), 1);
}

#[gpui::test]
fn a_long_command_has_to_be_seen_first(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        let id = chat.plan("shell");
        let lines: Vec<String> = (0..100).map(|index| format!("echo {index}")).collect();
        let command = lines.join("\n");
        chat.ask(
            &id,
            "Run echo 0 ...",
            json!({ "command": command }),
            "Why not",
        );
    });
    user.wait(5000);
    user.press("Approve");
    assert_eq!(user.wants(), []);
    for _ in 0..20 {
        user.scroll(-200.0);
    }
    assert!(user.find("echo 0").is_some());
    for _ in 0..20 {
        user.scroll(200.0);
    }
    user.wait(1000);
    user.press("Approve");
    assert_eq!(user.wants().len(), 1);
}

#[gpui::test]
fn the_keyboard_reaches_everything(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.say("See [the docs](https://example.com/a).");
        chat.command("cargo test", "all fine", 0, 5);
        ask(chat);
    });
    user.wait(1000);
    // A question comes first, and its safe answer before the other one.
    user.keys("tab enter");
    assert!(matches!(&user.wants()[..], [Want::Deny { .. }]));
    user.keys("escape shift-tab");
    user.keys("escape");
    user.change(|chat| {
        let id = "id-6".to_owned();
        chat.answer(&id, false);
        chat.end(10);
    });
    user.keys("tab enter");
    let target = Target::Address("https://example.com/a".into());
    assert_eq!(user.wants(), [Want::Open(target)]);
    user.keys("tab space");
    assert!(user.find("all fine").is_some());
    user.keys("space");
    assert_eq!(user.find("all fine"), None);
}

#[gpui::test]
fn it_follows_only_at_the_end(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        long(chat, "Before", 60);
    });
    user.change(|chat| long(chat, "New", 5));
    assert!(user.find("New 4.").is_some());
    assert_eq!(user.button("end"), None);

    user.scroll(-300.0);
    let place = user.place("Before 50.");
    user.change(|chat| long(chat, "Newer", 5));
    assert_eq!(user.place("Before 50."), place);
    assert_eq!(user.find("Newer 4."), None);
    user.press("end");
    assert!(user.find("Newer 4.").is_some());
    user.change(|chat| long(chat, "Newest", 5));
    assert!(user.find("Newest 4.").is_some());
    assert!(user.is_following());
}

#[gpui::test]
fn older_turns_come_in_without_moving_anything(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        for turn in 0..30 {
            chat.prompt(&format!("Prompt {turn}"));
            chat.say(&format!("Reply {turn}\n\nMore of {turn}"));
            chat.end(10);
        }
        chat.forget_older(10);
    });
    assert_eq!(user.wants(), []);
    for _ in 0..10 {
        user.scroll(-200.0);
    }
    let cursor = "before 20".to_owned();
    let want = Want::LoadOlder { cursor };
    let wants = user.wants();
    assert_eq!(wants, std::slice::from_ref(&want));
    user.update(|transcript, cx| transcript.failed(&want, "No connection".into(), cx));
    user.wait(1000);
    // It doesn't try again by itself.
    assert_eq!(user.wants(), []);
    user.press("LoadOlder");
    assert_eq!(user.wants(), [want]);
    let place = user.place("Reply 20");
    user.change(|chat| chat.load_older(8));
    assert_eq!(user.place("Reply 20"), place);
    user.scroll(-150.0);
    assert!(user.find("Reply 19").is_some());
}

#[gpui::test]
fn links_say_where_they_lead(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.say("See [example.org](https://evil.example.com/a) or [this](javascript:alert).");
        chat.end(10);
    });
    let link = user.place("example.org");
    user.cx.simulate_mouse_move(link, None, Modifiers::none());
    assert!(user.button("target").is_some());
    user.drag(link, link + point(px(30.0), px(0.0)));
    assert_eq!(user.wants(), []);
    user.click(link);
    let target = Target::Address("https://evil.example.com/a".into());
    assert_eq!(user.wants(), [Want::Open(target)]);
    // What it really leads to is in the text, too.
    assert!(user.find("(evil.example.com)").is_some());
    let other = user.place("this");
    user.click(other);
    assert_eq!(user.wants(), []);
}

#[gpui::test]
fn the_right_button_offers_to_copy(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.say("Some text and [a link](https://example.com/a).");
        chat.end(10);
    });
    let text = user.place("Some");
    user.click_times(text, 2);
    let (link, none) = (user.place("a link"), Modifiers::none());
    user.cx.simulate_mouse_move(link, None, none);
    let copied = |user: &mut User, keys: &str| {
        user.cx.simulate_mouse_down(link, MouseButton::Right, none);
        user.cx.simulate_mouse_up(link, MouseButton::Right, none);
        user.keys(keys);
        let item = user.cx.read_from_clipboard();
        item.and_then(|item| item.text()).unwrap_or_default()
    };
    assert_eq!(copied(&mut user, "down enter"), "Some");
    assert_eq!(
        copied(&mut user, "down down enter"),
        "https://example.com/a"
    );
    assert_eq!(user.wants(), []);
}

#[gpui::test]
fn a_box_of_code_can_be_copied_as_a_whole(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..120).map(|index| format!("line({index});")).collect();
    let code = lines.join("\n");
    let text = format!("Look:\n\n```js\n{code}\n```\n\nThat's it.");
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.say(&text);
        chat.end(10);
    });
    user.keys("home");
    let place = user.place("line(1)");
    user.cx.simulate_mouse_move(place, None, Modifiers::none());
    user.press("copy");
    let item = user.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(item, Some(code));
}

#[gpui::test]
fn it_jumps_from_prompt_to_prompt(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        for turn in 0..5 {
            chat.prompt(&format!("Prompt {turn}"));
            long(chat, "Line", 40);
            chat.end(10);
        }
    });
    let mut tops = Vec::new();
    for turn in [4, 3, 2] {
        user.keys("alt-up");
        tops.push(user.place(&format!("Prompt {turn}")).y);
    }
    user.keys("alt-down");
    tops.push(user.place("Prompt 3").y);
    assert!(tops.iter().all(|top| *top == tops[0]), "{tops:?}");
    user.keys("alt-down alt-down");
    assert!(user.is_following());
}

#[gpui::test]
fn it_says_what_the_user_wants(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.say("Working on it");
    });
    let turn = user.chat.borrow().turn().to_owned();
    user.press("Stop");
    assert_eq!(user.wants(), [Want::Stop { turn: turn.clone() }]);
    user.press("Stop");
    assert_eq!(user.wants(), []);
    user.change(|chat| chat.fail("connection", "The connection was lost."));
    user.press("Resume");
    assert_eq!(user.wants(), [Want::Resume { turn }]);
    user.change(|chat| {
        chat.resume();
        chat.fail("signInNeeded", "Please sign in again.");
    });
    user.press("SignIn");
    assert_eq!(user.wants(), [Want::SignIn]);
}

#[gpui::test]
fn another_width_or_theme_keeps_the_place(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        let word = "word ".repeat(60);
        let text: Vec<String> = (0..60).map(|index| format!("{index}. {word}")).collect();
        for text in text {
            chat.say(&text);
        }
    });
    user.scroll(-3000.0);
    let first = |user: &mut User| {
        user.cx.update(|_, cx| {
            let transcript = user.transcript.read(cx);
            transcript.document.rows()[transcript.scroll.placed()[0].index].key
        })
    };
    let before = first(&mut user);
    user.cx.simulate_resize(size(px(500.0), px(600.0)));
    user.cx.run_until_parked();
    assert_eq!(first(&mut user), before);
    user.cx
        .update(|window, cx| Theme::change(ThemeMode::Dark, Some(window), cx));
    user.cx.run_until_parked();
    assert_eq!(first(&mut user), before);
}

/// Everything that's still true comes again, part by part, and nobody should see that.
#[gpui::test]
fn a_reply_that_starts_again_doesnt_flicker(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.say("First part.");
        chat.command("cargo test", "all fine", 0, 5);
        chat.say("Half a sen");
    });
    let line = user.place("cargo test");
    user.click(line);
    assert!(user.find("all fine").is_some());
    let key = user.key("cargo test");
    user.change(|chat| chat.start_again(2));
    assert!(user.find("all fine").is_some());
    user.wait(100);
    assert_eq!(user.find("all fine"), None);
    assert!(user.find("First part.").is_some());
    user.change(|chat| {
        chat.command("cargo test", "all fine", 0, 5);
        chat.say("A whole sentence.");
    });
    assert!(user.find("A whole sentence.").is_some());
    let _ = key;
}
