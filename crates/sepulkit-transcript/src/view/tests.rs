//! What the user does and sees, without a real window. GPUI's test platform has a clock and a
//! clipboard of its own, and all its letters are equally wide.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

// Not everything, because GPUI's own `test` would replace the usual one.
use ahp_types::commands::{ContentEncoding, ResourceReadResult};
use gpui_kit::{
    App, AppContext, Bounds, ClipboardItem, Context, Entity, FocusHandle, Focusable,
    InteractiveElement, IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    ParentElement, Pixels, PlatformInput, Point, Render, ScrollDelta, ScrollEvent, Styled,
    TestAppContext, VisualTestContext, Window, canvas,
    component::{self, Root, Theme, ThemeMode, scroll::ScrollbarHandle},
    div, point, px, size,
};
use serde_json::json;

use super::{Scrolled, Source, Transcript, init};
use crate::{
    document::{Content, Document, Key, Position},
    link::Target,
    markdown::Kind,
    sample::{Chat, next_question},
    spot::Spot,
    want::Want,
};

mod anything;
mod drawings;
mod find;
mod images;
mod mention;
mod outcome;
mod recordings;

/// What an app has around the transcript.
struct Frame {
    transcript: Entity<Transcript>,
    /// There's another view in its place.
    is_hidden: bool,
    /// Something like a dialog is above it.
    is_covered: bool,
    /// Something small is.
    note: Option<Bounds<Pixels>>,
    /// How wide something is to its left.
    left: Pixels,
    /// Something else that can have the focus.
    other: FocusHandle,
    /// Is called whenever there's a new picture.
    watch: Option<Watch>,
}

type Watch = Rc<dyn Fn(&Window, &App)>;

impl Render for Frame {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let transcript = (!self.is_hidden).then(|| self.transcript.clone());
        let left = div().w(self.left).h_full().flex_none();
        let cover = self
            .is_covered
            .then(|| div().absolute().inset_0().occlude());
        let note = self.note.map(|bounds| {
            let place = div().absolute().left(bounds.left()).top(bounds.top());
            place.w(bounds.size.width).h(bounds.size.height).occlude()
        });
        let watch = self.watch.clone().map(|watch| {
            let paint = move |_: Bounds<Pixels>, (): (), window: &mut Window, cx: &mut App| {
                watch(window, cx);
            };
            canvas(|_, _, _| (), paint).absolute().size_0()
        });
        div()
            .size_full()
            .flex()
            .child(left.track_focus(&self.other))
            .child(div().flex_1().min_w_0().h_full().children(transcript))
            .children(cover)
            .children(note)
            .children(watch)
    }
}

/// A window with a transcript, and somebody who uses it.
struct User<'a> {
    chat: Rc<RefCell<Chat>>,
    frame: Entity<Frame>,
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
            cx.subscribe(&transcript, move |_, transcript, want: &Want, cx| {
                // Whoever may only watch changes nothing, and lets no extension do something.
                let is_reading = matches!(
                    want,
                    Want::Read(_)
                        | Want::ReadForSearch(_)
                        | Want::Image(_)
                        | Want::LoadOlder { .. }
                        | Want::Open(_)
                        | Want::Look(_)
                        | Want::Play { .. }
                        | Want::Pause
                );
                let is_view_only = transcript.read(cx).document.is_view_only();
                assert!(is_reading || !is_view_only, "{want:?}");
                all.borrow_mut().push(want.clone());
            })
            .detach();
            let frame = cx.new(|cx| Frame {
                transcript: transcript.clone(),
                is_hidden: false,
                is_covered: false,
                note: None,
                left: px(0.0),
                other: cx.focus_handle(),
                watch: None,
            });
            *shown.borrow_mut() = Some((transcript, frame.clone()));
            Root::new(frame, window, cx)
        });
        let (transcript, frame) = shown.borrow_mut().take().unwrap();
        cx.update(|window, cx| {
            let focus = transcript.read(cx).focus.clone();
            window.focus(&focus, cx);
            window.activate_window();
        });
        cx.simulate_resize(size(px(800.0), px(600.0)));
        cx.run_until_parked();
        Self {
            chat,
            frame,
            transcript,
            wants,
            cx,
        }
    }

    /// Something in the app changes, but not in the transcript.
    fn around(&mut self, change: impl FnOnce(&mut Frame)) {
        self.frame.update(self.cx, |frame, cx| {
            change(frame);
            cx.notify();
        });
        self.cx.run_until_parked();
    }

    /// The host says something new.
    fn change(&mut self, change: impl FnOnce(&mut Chat)) {
        change(&mut self.chat.borrow_mut());
        let transcript = &self.transcript;
        transcript.update(self.cx, |transcript, cx| transcript.changed(cx));
        self.wait(20);
    }

    /// The host sends the chat anew, but only the newest turns, as after its restart.
    fn open_again(&mut self, turns: usize) {
        self.chat.borrow_mut().forget_older(turns);
        self.update(Transcript::opened_again);
        self.wait(20);
    }

    /// Whether the rows are older than what the host has sent.
    fn is_behind(&mut self) -> bool {
        let transcript = self.transcript.clone();
        self.cx.update(|_, cx| transcript.read(cx).behind.is_some())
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

    /// How many pictures there are in so many seconds.
    fn count_pictures(&mut self, seconds: usize) -> usize {
        let count = Rc::new(Cell::new(0));
        let counter = count.clone();
        self.around(|frame| {
            frame.watch = Some(Rc::new(move |_, _| counter.set(counter.get() + 1)))
        });
        count.set(0);
        (0..seconds).for_each(|_| self.wait(1000));
        count.get()
    }

    /// What the user has wanted since the last time.
    fn wants(&mut self) -> Vec<Want> {
        self.wants.borrow_mut().drain(..).collect()
    }

    /// The middle of the first letter of a text that's visible.
    fn find(&mut self, text: &str) -> Option<Point<Pixels>> {
        let transcript = self.transcript.clone();
        self.cx.update(|_, cx| transcript.read(cx).place_of(text))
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

    /// The middle of a button.
    #[track_caller]
    fn middle(&mut self, button: &'static str) -> Point<Pixels> {
        let bounds = self.button(button);
        let bounds = bounds.unwrap_or_else(|| panic!("there's no button {button}"));
        bounds.center()
    }

    #[track_caller]
    fn press(&mut self, button: &'static str) {
        let place = self.middle(button);
        self.click(place);
    }

    /// Presses a key of the app for one of the answers.
    fn press_key(&mut self, approves: bool) {
        let transcript = self.transcript.clone();
        self.cx.update(|window, cx| {
            transcript.update(cx, |transcript, cx| match approves {
                true => transcript.approve(window, cx),
                false => transcript.deny(window, cx),
            });
        });
        self.cx.run_until_parked();
    }

    fn answer(&mut self, approves: bool) -> Vec<Want> {
        self.press_key(approves);
        self.wants()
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

    /// `ctrl` stands for the key that does the same on macOS.
    fn keys(&mut self, keys: &str) {
        let keys = match cfg!(target_os = "macos") {
            true => keys.replace("ctrl-", "cmd-"),
            false => keys.to_owned(),
        };
        self.cx.simulate_keystrokes(&keys);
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

    /// What's selected, without using the clipboard.
    fn selected(&mut self) -> Option<String> {
        let transcript = self.transcript.clone();
        self.cx.update(|_, cx| {
            let transcript = transcript.read(cx);
            let selected = transcript.selected?;
            Some(selected.copy(&transcript.document))
        })
    }

    fn position(&mut self) -> Option<Position> {
        self.cx.update(|_, cx| self.transcript.read(cx).position())
    }

    /// Starts the app again. At first, it only has the newest turns.
    fn restart(&mut self, turns: usize, position: &Position) {
        self.chat.borrow_mut().forget_older(turns);
        let (chat, wants) = (self.chat.clone(), self.wants.clone());
        let document = Document::new(&chat.borrow().state);
        let source: Source = Rc::new(move |_, see| see(&chat.borrow().state));
        let position = position.clone();
        self.transcript = self.cx.update(|window, cx| {
            let transcript = cx.new(|cx| {
                let mut transcript = Transcript::new(document, source, cx);
                transcript.go_to(position, cx);
                transcript
            });
            cx.subscribe(&transcript, move |_, want: &Want, _| {
                wants.borrow_mut().push(want.clone());
            })
            .detach();
            window.focus(&transcript.focus_handle(cx), cx);
            transcript
        });
        let transcript = self.transcript.clone();
        self.around(|frame| frame.transcript = transcript);
    }

    /// Loads older turns as long as the transcript wants them. Returns how often that was.
    fn load_older(&mut self, count: usize) -> usize {
        let mut times = 0;
        while let [want] = &self.wants()[..] {
            assert!(matches!(want, Want::LoadOlder { .. }), "{want:?}");
            self.change(|chat| chat.load_older(count));
            times += 1;
        }
        times
    }

    fn current(&mut self) -> Option<(Key, Spot)> {
        self.cx.update(|_, cx| self.transcript.read(cx).current)
    }

    /// Clicks on the button that allows a call, and returns whether it counts. If it does, the
    /// answer gets lost on its way.
    fn can_approve(&mut self) -> bool {
        self.press("Approve");
        let wants = self.wants();
        for want in &wants {
            assert!(matches!(want, Want::Approve { .. }), "{want:?}");
            self.update(|transcript, cx| transcript.failed(want, "Lost".into(), cx));
        }
        !wants.is_empty()
    }

    /// The row with the buttons of a question.
    fn key_of_question(&mut self, number: usize) -> Key {
        let transcript = self.transcript.clone();
        self.cx
            .update(|_, cx| transcript.read(cx).document.questions()[number].0)
    }

    /// The row that has this text.
    #[track_caller]
    fn key(&mut self, text: &str) -> Key {
        let transcript = self.transcript.clone();
        self.cx.update(|_, cx| {
            let rows = transcript.read(cx).document.rows();
            let has_text =
                |content: &Content| content.text().is_some_and(|it| it.text().contains(text));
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

/// Whoever clicks right after something like this has wanted to click on something else.
#[gpui::test]
fn buttons_wait_again_after_anything_unexpected(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        ask(chat);
    });
    let expect_pause = |user: &mut User, what: &str| {
        assert!(!user.can_approve(), "{what}");
        user.wait(1000);
        assert!(user.can_approve(), "{what}");
        user.wait(1000);
    };
    expect_pause(&mut user, "It's new.");
    user.around(|frame| frame.is_hidden = true);
    user.wait(5000);
    user.around(|frame| frame.is_hidden = false);
    expect_pause(&mut user, "There was something else in its place.");
    user.around(|frame| frame.is_covered = true);
    user.wait(5000);
    assert!(!user.can_approve());
    user.around(|frame| frame.is_covered = false);
    expect_pause(&mut user, "Something was above it.");
    // The buttons are at the same place as before, but everything was drawn anew.
    user.around(|frame| frame.is_hidden = true);
    user.cx.simulate_resize(size(px(790.0), px(600.0)));
    user.wait(5000);
    user.around(|frame| frame.is_hidden = false);
    expect_pause(
        &mut user,
        "There was something else, and it's narrower now.",
    );
    user.around(|frame| frame.left = px(30.0));
    expect_pause(&mut user, "It has moved to the side.");
    // Nothing of that has happened.
    user.around(|_| {});
    assert!(user.can_approve());
}

/// A name can be long and the window narrow, but nothing of it may be missing.
#[gpui::test]
fn the_button_shows_the_whole_name_of_the_device(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        ask(chat);
    });
    let words = "The old computer below the desk in the kitchen";
    let word = "x".repeat(60);
    for name in ["server", words, &word] {
        let name = name.to_owned();
        user.update(|transcript, cx| transcript.set_device(Some(name.into()), cx));
        user.cx.simulate_resize(size(px(1_000.0), px(900.0)));
        let line = user.button("name").unwrap().size;
        for width in [800.0, 420.0, 240.0] {
            user.cx.simulate_resize(size(px(width), px(900.0)));
            user.wait(1000);
            let (label, button) = (
                user.button("name").unwrap(),
                user.button("Approve").unwrap(),
            );
            let lines = label.size.height / line.height;
            let is_there = label.size.width * lines >= line.width && lines.fract() == 0.0;
            assert!(is_there, "{line:?} {label:?}");
            assert!(button.contains(&label.origin) && button.contains(&label.bottom_right()));
            assert!(
                button.left() > px(0.0) && button.right() < px(width),
                "{button:?}"
            );
            assert!(user.can_approve());
        }
    }
}

/// The author can have a long name, too, but nobody could read a text with one letter in each line.
#[gpui::test]
fn a_prompt_has_room_next_to_its_author(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.start(json!({
            "text": "Read the new issues",
            "origin": { "kind": "automation" },
            "_meta": { "sepulkit": { "sender": "The new issues of all projects" } },
        }));
    });
    let tops = [800.0, 420.0, 240.0].map(|width| {
        user.cx.simulate_resize(size(px(width), px(600.0)));
        user.wait(1000);
        let [first, last] = ["Read", "issues"].map(|word| user.place(word).y);
        assert_eq!(first, last, "{width}");
        first
    });
    // If there's too little of it, the text is below them, and they can have more than one line.
    assert!(tops[0] < tops[1] && tops[1] < tops[2], "{tops:?}");
}

/// The start of a command says more than that it's in the background. But a failure stays.
#[gpui::test]
fn a_note_goes_before_the_command_does(cx: &mut TestAppContext) {
    let long = "npm run dev -- --port 5173 --host 0.0.0.0 --open".repeat(3);
    for (command, code, expected) in [
        ("npm start", None, [true, true, false]),
        (&long, None, [true, false, false]),
        (&long, Some(1), [true; 3]),
    ] {
        let mut user = User::new(cx, |chat| {
            chat.prompt("Go");
            match code {
                Some(code) => chat.command(command, "", code, 1000),
                None => chat.command_in_background(command, "server"),
            };
        });
        let shown = [800.0, 500.0, 300.0].map(|width| {
            user.cx.simulate_resize(size(px(width), px(600.0)));
            user.wait(1000);
            user.button("note").is_some()
        });
        assert_eq!(shown, expected, "{command} {code:?}");
    }
}

/// The name of a file says the most, and then how much has changed in there.
#[gpui::test]
fn a_long_path_loses_its_beginning(cx: &mut TestAppContext) {
    let path = "crates/sepulkit-desktop/src/view/pane/composer/attachments.rs";
    let diff = "@@ -1,1 +1,1 @@\n-one\n+two\n";
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.edit_all(&[("b.rs", diff, 1, 1), (path, diff, 1, 1)]);
        chat.end(10);
    });
    let line = user.place("Edit b.rs");
    user.click(line);
    for (width, has_start) in [(900.0, true), (360.0, false)] {
        user.cx.simulate_resize(size(px(width), px(600.0)));
        user.wait(1000);
        let left = user.place("Edit b.rs").x;
        let start = user.find("crates/").filter(|start| start.x > left);
        assert_eq!(start.is_some(), has_start, "{width}");
        let (name, note) = (user.place("attachments.rs").x, user.button("note").unwrap());
        assert!(
            left < name && name < note.left() && note.right() < px(width),
            "{width}"
        );
    }
    user.keys("ctrl-a");
    let expected = format!("* `{path}` (+1 −1)");
    let copied = user.copied();
    assert!(copied.contains(&expected), "{copied}");
}

/// Its title isn't visible any more, and what comes and goes beside the buttons moves nothing.
#[gpui::test]
fn the_end_of_a_long_question_says_where_it_is(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        let id = chat.plan("shell");
        let lines: Vec<String> = (0..100).map(|index| format!("echo {index}")).collect();
        let arguments = json!({ "command": lines.join("\n") });
        chat.ask(&id, "Run echo 0 ...", arguments, "Why not");
    });
    user.update(|transcript, cx| {
        transcript.set_device(Some("The old computer below the desk".into()), cx);
    });
    // Beside the name, there's space for everything, for "Deny", and for nothing.
    for width in [800.0, 560.0, 420.0] {
        user.cx.simulate_resize(size(px(width), px(600.0)));
        user.keys("end");
        user.wait(1000);
        assert_eq!(user.find("Why not"), None);
        assert!(user.button("hint").unwrap().size.width > px(200.0));
        assert!(!user.can_approve());
        let before = user.button("name").unwrap();
        for _ in 0..20 {
            user.scroll(-200.0);
        }
        user.keys("end");
        user.wait(1000);
        assert_eq!(user.button("hint"), None);
        assert_eq!(user.button("name"), Some(before));
        assert!(user.can_approve());
        // It starts again for the next width.
        user.update(|transcript, cx| transcript.set_device(Some("laptop".into()), cx));
        user.update(|transcript, cx| {
            transcript.set_device(Some("The old computer below the desk".into()), cx);
        });
    }
}

/// All of the question is there, so nobody would know what to scroll for.
#[gpui::test]
fn the_space_above_a_question_doesnt_matter(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        long(chat, "Before", 30);
    });
    // While the window gets its size, nobody sees the question.
    user.around(|frame| frame.is_covered = true);
    user.change(ask);
    let top_and_space = |user: &mut User| {
        let transcript = user.transcript.clone();
        user.cx.update(|_, cx| {
            let transcript = transcript.read(cx);
            let (_, rows) = transcript.document.questions().remove(0);
            let gap = transcript.document.rows()[rows.start].gap;
            let space = f32::from(transcript.shared.palette.gap(gap));
            (transcript.scroll.find(rows.start).unwrap().top, space)
        })
    };
    let (top, space) = top_and_space(&mut user);
    let height = 600.0 - top - space * 0.5;
    user.cx.simulate_resize(size(px(800.0), px(height)));
    assert!(top_and_space(&mut user).0 < -2.0);
    user.around(|frame| frame.is_covered = false);
    user.wait(1000);
    assert!(user.can_approve());
}

/// Otherwise, somebody could allow it in the wrong place.
#[gpui::test]
fn another_device_has_to_be_noticed_first(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        ask(chat);
    });
    user.wait(1000);
    for device in [Some("server"), Some("laptop"), None] {
        assert!(user.can_approve());
        user.wait(1000);
        user.update(|transcript, cx| transcript.set_device(device.map(Into::into), cx));
        assert!(!user.can_approve());
        // Nothing has changed.
        user.wait(500);
        user.update(|transcript, cx| transcript.set_device(device.map(Into::into), cx));
        user.wait(500);
    }
    assert!(user.can_approve());
}

/// Whoever may only watch can't change anything, whatever they try, and can read everything.
#[gpui::test]
fn rights_can_change_at_any_moment(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.command("cargo test", "all fine", 0, 5);
        ask(chat);
    });
    user.wait(1000);
    user.keys("tab tab");
    let approve = user.middle("Approve");
    let key = user.key_of_question(0);
    assert_eq!(user.current(), Some((key, Spot::Approve)));
    user.update(|transcript, cx| transcript.set_view_only(true, cx));
    user.wait(1000);
    user.keys("enter");
    user.click(approve);
    for approves in [true, false] {
        user.wait(3000);
        assert_eq!(user.answer(approves), []);
    }
    user.update(|transcript, cx| transcript.stop(cx));
    assert_eq!(user.wants(), []);
    for name in ["Approve", "Deny", "Stop"] {
        assert_eq!(user.button(name), None, "{name}");
    }
    let line = user.place("cargo test");
    user.click(line);
    assert!(user.find("all fine").is_some());
    user.keys("ctrl-a");
    assert!(user.copied().contains(COMMAND));

    user.update(|transcript, cx| transcript.set_view_only(false, cx));
    assert!(!user.can_approve());
    user.wait(1000);
    assert!(user.can_approve());
    user.press("Stop");
    assert!(matches!(&user.wants()[..], [Want::Stop { .. }]));

    // Usually, a key marks the first one of several questions.
    user.change(ask);
    user.keys("escape");
    user.wait(3000);
    user.update(|transcript, cx| transcript.set_view_only(true, cx));
    assert_eq!(user.answer(true), []);
    assert_eq!(user.current(), None);
}

/// An app can have keys for the answers. They work while the focus is somewhere else.
#[gpui::test]
fn the_app_can_answer_for_the_user(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        ask(chat);
    });
    assert_eq!(user.answer(true), []);
    user.wait(3000);
    // Nobody can see the question.
    user.around(|frame| frame.is_hidden = true);
    user.wait(3000);
    assert_eq!(user.answer(true), []);
    user.around(|frame| (frame.is_hidden, frame.is_covered) = (false, true));
    user.wait(3000);
    assert_eq!(user.answer(true), []);
    user.around(|frame| frame.is_covered = false);
    user.wait(3000);
    let wants = user.answer(true);
    assert!(matches!(&wants[..], [Want::Approve { .. }]), "{wants:?}");
    user.wait(3000);
    assert_eq!(user.answer(true), []);
}

/// The same rules are for the button that allows everything from now on, and for its key.
#[gpui::test]
fn everything_is_allowed_with_one_click(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        ask(chat);
    });
    let press_key = |user: &mut User| {
        let transcript = user.transcript.clone();
        user.cx.update(|window, cx| {
            transcript.update(cx, |transcript, cx| transcript.approve_all(window, cx));
        });
        user.cx.run_until_parked();
        user.wants()
    };
    user.wait(3000);
    assert_eq!(user.button("ApproveAll"), None);
    assert_eq!(press_key(&mut user), []);

    user.update(|transcript, cx| transcript.set_offers_all(true, cx));
    user.press("ApproveAll");
    assert_eq!(user.wants(), [], "that was too early");
    user.wait(1000);
    user.press("ApproveAll");
    let wants = user.wants();
    let [want @ Want::ApproveAll { .. }] = &wants[..] else {
        panic!("{wants:?}");
    };
    assert!(
        user.find("Allowing").is_none(),
        "that's a label, and no text"
    );
    user.press("ApproveAll");
    user.press("Deny");
    assert_eq!(user.wants(), [], "one answer is enough");
    user.update(|transcript, cx| transcript.failed(want, "No connection".into(), cx));
    assert_eq!(press_key(&mut user), [], "that was too early");
    user.wait(3000);
    let wants = press_key(&mut user);
    assert!(matches!(&wants[..], [Want::ApproveAll { .. }]), "{wants:?}");
}

/// Each press is about what the user sees at that moment.
#[gpui::test]
fn a_key_only_answers_the_marked_question(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        ask(chat);
        ask(chat);
    });
    user.wait(1000);
    // Which one of the two would it be?
    assert_eq!(user.answer(false), []);
    let first = user.key_of_question(0);
    assert_eq!(user.current(), Some((first, Spot::Deny)));
    // This is what happens while the key is held down.
    for pause in [1000, 30, 30] {
        user.wait(pause);
        assert_eq!(user.answer(false), []);
    }
    user.wait(3000);
    let wants = user.answer(false);
    let [want @ Want::Deny { call, .. }] = &wants[..] else {
        panic!("{wants:?}");
    };
    // The host takes its time. Whoever presses again doesn't mean the other question.
    user.wait(3000);
    assert_eq!(user.answer(true), []);
    // It got lost, so the first one is open again, but not for the first moment.
    user.update(|transcript, cx| transcript.failed(want, "Lost".into(), cx));
    user.wait(100);
    assert_eq!(user.answer(true), []);
    // Somebody else has answered it. Now it's clear which one is left, but was that one meant?
    user.change(|chat| chat.answer(call, true));
    user.wait(3000);
    assert_eq!(user.answer(true), []);
    let second = user.key_of_question(0);
    assert_ne!(second, first);
    assert_eq!(user.current(), Some((second, Spot::Approve)));
    user.wait(3000);
    let wants = user.answer(true);
    assert!(matches!(&wants[..], [Want::Approve { .. }]), "{wants:?}");
}

/// A question that has just come can't be answered yet, but the user could mean it.
#[gpui::test]
fn a_key_never_answers_the_other_question(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        ask(chat);
    });
    user.wait(1000);
    user.change(ask);
    assert_eq!(user.answer(true), []);
    let first = user.key_of_question(0);
    assert_eq!(user.current(), Some((first, Spot::Approve)));
}
/// If a question is gone, the keyboard doesn't go on to another one by itself.
#[gpui::test]
fn an_answer_is_never_about_another_question(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        ask(chat);
        ask(chat);
    });
    user.keys("tab tab tab");
    let second = (user.key_of_question(1), Spot::Deny);
    assert_eq!(user.current(), Some(second));
    user.change(|chat| chat.start_again(1));
    user.wait(100);
    user.wait(1000);
    user.keys("enter");
    assert_eq!(user.wants(), []);
    assert!(user.can_approve());
}

/// Something small can be enough to hide what matters.
#[gpui::test]
fn nobody_has_seen_what_was_covered(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        long(chat, "Before", 30);
    });
    // The end of the command is below it, and the buttons aren't.
    user.change(ask);
    let command = user.place(COMMAND);
    user.chat.borrow_mut().stop(10);
    user.change(|chat| chat.prompt("Again"));
    let note = Bounds {
        origin: command + point(px(60.0), px(-10.0)),
        size: size(px(300.0), px(25.0)),
    };
    user.around(|frame| frame.note = Some(note));
    user.change(|chat| {
        long(chat, "Before", 30);
        ask(chat);
    });
    let above_note = user.place(COMMAND).y - note.top();
    assert!(
        above_note > px(0.0) && above_note < px(25.0),
        "{above_note:?}"
    );
    user.wait(5000);
    assert!(!user.can_approve());
    user.around(|frame| frame.note = None);
    assert!(!user.can_approve());
    user.wait(1000);
    assert!(user.can_approve());
}

/// The question was only complete while a dialog was above it.
#[gpui::test]
fn what_was_below_a_dialog_has_to_be_seen(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        long(chat, "Before", 30);
    });
    user.cx.simulate_resize(size(px(800.0), px(260.0)));
    user.around(|frame| frame.is_covered = true);
    user.change(ask);
    assert!(user.find("It can't be taken back.").is_some());
    user.wait(1000);
    // Something comes below it.
    user.change(|chat| long(chat, "After", 3));
    assert_eq!(user.find("It can't be taken back."), None);
    user.around(|frame| frame.is_covered = false);
    user.wait(1000);
    assert!(user.button("hint").is_some());
    assert!(!user.can_approve());
}

/// The mouse was pressed before the buttons counted.
#[gpui::test]
fn a_click_has_to_begin_when_the_buttons_count(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        ask(chat);
    });
    let (button, none) = (MouseButton::Left, Modifiers::none());
    let place = user.middle("Approve");
    user.wait(500);
    user.cx.simulate_mouse_move(place, None, none);
    user.cx.simulate_mouse_down(place, button, none);
    user.wait(1000);
    user.cx.simulate_mouse_up(place, button, none);
    assert_eq!(user.wants(), []);
    assert!(user.can_approve());
}

/// The click only closes the menu.
#[gpui::test]
fn a_click_beside_a_menu_approves_nothing(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        ask(chat);
    });
    user.wait(1000);
    // The menu is far away from the buttons.
    let beside = point(px(500.0), px(480.0));
    let none = Modifiers::none();
    user.cx
        .simulate_mouse_down(beside, MouseButton::Right, none);
    user.cx.simulate_mouse_up(beside, MouseButton::Right, none);
    user.wait(1000);
    assert!(!user.can_approve());
    user.wait(1000);
    assert!(user.can_approve());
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
    user.wait(1000);
    // Everything is there, so there's nothing to scroll, and nothing to wait for.
    assert_eq!(user.button("hint"), None);
    let pictures = user.count_pictures(5);
    assert_eq!(pictures, 0);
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

/// Seeing both ends isn't enough.
#[gpui::test]
fn the_middle_of_a_command_has_to_be_seen(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        let id = chat.plan("shell");
        let lines: Vec<String> = (0..38).map(|index| format!("echo {index}")).collect();
        let arguments = json!({ "command": lines.join("\n") });
        chat.ask(&id, "Run echo 0 ...", arguments, "Why not");
    });
    user.cx.simulate_resize(size(px(800.0), px(300.0)));
    user.wait(100);
    user.keys("home");
    assert!(user.find("echo 0").is_some());
    user.keys("end");
    user.wait(1000);
    assert!(user.button("hint").is_some());
    assert!(!user.can_approve());
    for _ in 0..10 {
        user.scroll(-100.0);
    }
    user.keys("end");
    user.wait(1000);
    assert_eq!(user.button("hint"), None);
    assert!(user.can_approve());
}

/// Opening something in a question changes it, but the rest of it is as the user has seen it.
#[gpui::test]
fn only_what_was_opened_has_to_be_seen(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        let id = chat.plan("ext");
        chat.ask_extension(&id, &next_question(), "");
    });
    user.cx.simulate_resize(size(px(800.0), px(1000.0)));
    user.wait(1000);
    assert!(user.can_approve());
    // Its start isn't visible any more.
    user.cx.simulate_resize(size(px(800.0), px(340.0)));
    user.keys("end");
    user.wait(1000);
    assert_eq!(user.find("It could send"), None);
    assert!(user.can_approve());

    let toggle = user.middle("Toggle");
    user.click(toggle);
    assert_eq!(user.middle("Toggle"), toggle);
    user.keys("end");
    user.wait(1000);
    assert!(!user.can_approve());
    for _ in 0..10 {
        user.scroll(-100.0);
    }
    user.keys("end");
    user.wait(1000);
    assert!(user.can_approve());
    // Whoever closes it again has seen everything that's left.
    user.keys("shift-tab shift-tab enter end");
    assert!(matches!(user.current(), Some((_, Spot::Toggle))));
    assert!(!user.can_approve());
    user.wait(1000);
    assert!(user.can_approve());
}

/// Nobody knows how wide a font is before it's there, so the widths of columns are estimates.
#[gpui::test]
fn no_word_in_a_table_is_split(cx: &mut TestAppContext) {
    let user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.say("One:\n\n| Before | 1,000,000 |\n|---|---|\n| `cache.rs` | **more** |");
        chat.say("Two:\n\n| B | 1 |\n|---|---|\n| c | m |");
    });
    let heights: Vec<f32> = user.cx.update(|_, cx| {
        let transcript = user.transcript.read(cx);
        let rows = transcript.document.rows();
        let is_table = |index: usize| {
            matches!(&*rows[index].content, Content::Block { block, .. }
                if matches!(block.kind, Kind::Table(_)))
        };
        let placed = transcript.scroll.placed().iter();
        let tables = placed.filter(|placed| is_table(placed.index));
        tables.map(|placed| placed.height).collect()
    });
    let [long, short] = heights[..] else {
        panic!("{heights:?}");
    };
    assert_eq!(long, short);
}

/// Nothing is wrong with a question that can be seen as a whole, so nobody has to scroll.
#[gpui::test]
fn a_question_says_at_once_whats_missing(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| chat.prompt("Go"));
    user.wait(100);
    ask(&mut user.chat.borrow_mut());
    let transcript = user.transcript.clone();
    // This is the first picture with the question.
    transcript.update(user.cx, |transcript, cx| transcript.changed(cx));
    assert!(user.button("Approve").is_some());
    assert_eq!(user.button("hint"), None);
}

/// Events come between a change and the picture that shows it. They're about the old picture.
#[gpui::test]
fn events_are_about_what_the_user_sees(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        for index in 0..20 {
            chat.command(&format!("test {index}"), "fine", 0, 5);
            chat.say(&format!("Text {index} with [a link](https://a.b/{index})"));
        }
    });
    let link = user.place("a link");
    let (text, line) = (user.place("Text 18"), user.place("test 19"));
    let target = {
        user.cx.simulate_mouse_move(link, None, Modifiers::none());
        let (_, link) = user.cx.update(|_, cx| {
            let transcript = user.transcript.read(cx);
            transcript.hovered.clone().unwrap()
        });
        link.target
    };
    let (button, modifiers) = (MouseButton::Left, Modifiers::none());
    let click = |position: Point<Pixels>| {
        let (click_count, first_mouse) = (1, false);
        [
            PlatformInput::MouseDown(MouseDownEvent {
                position,
                modifiers,
                button,
                click_count,
                first_mouse,
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                position,
                modifiers,
                button,
                click_count,
            }),
        ]
    };
    let events = [click(link), click(text), click(line)].concat();
    // There are fewer rows now, and some have other texts.
    let mut chat = user.chat.borrow_mut();
    chat.start_again(3);
    chat.say("Something that's completely different");
    drop(chat);
    let transcript = user.transcript.clone();
    user.cx.executor().advance_clock(Duration::from_secs(1));
    user.cx.update(|window, cx| {
        transcript.update(cx, |transcript, cx| {
            transcript.has_waited = true;
            transcript.changed(cx);
        });
        for event in events {
            window.dispatch_event(event, cx);
        }
    });
    user.wait(100);
    assert_eq!(user.wants(), [Want::Open(target)]);
    assert!(user.find("completely different").is_some());
}

#[gpui::test]
fn a_selection_stays_on_its_word_while_a_command_runs(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| chat.prompt("Go"));
    let mut id = String::new();
    user.change(|chat| {
        id = chat.plan("shell");
        chat.run(&id, "Run all tests", json!({ "command": "make" }));
        chat.print(&id, "✓ первый тест\n");
    });
    let line = user.place("all tests");
    user.click(line);
    let word = user.place("первый");
    user.click_times(word, 2);
    let mut output = "✓ первый тест\n".to_owned();
    for index in 0..50 {
        output.push_str(&format!("✓ ещё один тест, номер {index}\n"));
        user.change(|chat| chat.print(&id, &output));
        assert_eq!(user.selected().as_deref(), Some("первый"));
    }
    // What the other command prints is something else.
    user.change(|chat| chat.print(&id, "Всё по-другому: ✓✓✓\n"));
    assert_eq!(user.selected(), None);
}

#[gpui::test]
fn the_link_below_the_mouse_is_known_without_moving_it(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        long(chat, "Before", 20);
        chat.say("[a link](https://example.com/a)");
        long(chat, "After", 20);
        chat.end(10);
    });
    let place = user.place("After 10.");
    user.cx.simulate_mouse_move(place, None, Modifiers::none());
    assert_eq!(user.button("target"), None);
    let link = {
        let transcript = user.transcript.clone();
        user.cx
            .update(|_, cx| transcript.read(cx).shared.texts.find("a link"))
    };
    // It comes to the mouse, and not the other way around.
    let distance = match link {
        Some(link) => f32::from(link.y - place.y),
        None => {
            user.scroll(-300.0);
            let link = user.place("a link");
            f32::from(link.y - place.y)
        }
    };
    user.scroll(distance);
    let under = user.place("a link").y - place.y;
    assert!(f32::from(under).abs() < 8.0, "{under:?}");
    assert!(user.button("target").is_some());
    user.scroll(-60.0);
    assert_eq!(user.button("target"), None);
}

/// Somebody who works with the keyboard shouldn't have to start again after each answer.
#[gpui::test]
fn the_keyboard_keeps_its_place(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.command("first", "fine", 0, 5);
        chat.say("Text");
    });
    let mut id = String::new();
    user.change(|chat| {
        id = chat.plan("shell");
        chat.ask(&id, "Run second", json!({ "command": COMMAND }), "Why not");
    });
    user.wait(1000);
    user.keys("tab");
    let place = user.current().unwrap();
    assert_eq!(place.1, Spot::Deny);
    // A second press isn't about whatever comes next.
    user.keys("enter enter");
    assert_eq!(user.wants().len(), 1);
    assert_eq!(user.current(), Some(place));
    user.change(|chat| {
        chat.answer(&id, false);
        chat.say("[a link](https://example.com/a)");
    });
    let call = user.key("Run second");
    assert_eq!(user.current().map(|(key, _)| key), Some(call));
    user.keys("tab");
    let link = user.key("a link");
    assert_eq!(user.current(), Some((link, Spot::Link(0))));

    user.keys("tab");
    assert_eq!(user.current().map(|(_, spot)| spot), Some(Spot::Stop));
    user.keys("enter enter");
    assert_eq!(user.wants().len(), 1);
    // The turn has another last row now, and the link is above that.
    user.change(|chat| chat.stop(10));
    user.keys("shift-tab");
    assert_eq!(user.current(), Some((link, Spot::Link(0))));

    // Whoever comes back later starts with what's visible.
    let other = user.cx.update(|_, cx| user.frame.read(cx).other.clone());
    user.cx.update(|window, cx| window.focus(&other, cx));
    user.cx.run_until_parked();
    assert_eq!(user.current(), None);
}

#[gpui::test]
fn trying_again_happens_once(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.fail("connection", "The connection was lost.");
    });
    user.keys("tab enter enter");
    let wants = user.wants();
    assert!(matches!(&wants[..], [Want::Resume { .. }]), "{wants:?}");
    user.update(|transcript, cx| transcript.failed(&wants[0], "Lost".into(), cx));
    user.keys("enter");
    assert_eq!(user.wants(), wants);
}

/// While a key is held down, GPUI repeats what it does.
#[gpui::test]
fn holding_a_key_opens_a_link_once(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.say("[one](https://example.com/1) and [two](https://example.com/2)");
        chat.end(10);
    });
    user.keys("tab");
    for _ in 0..10 {
        user.keys("enter");
        user.wait(30);
    }
    let open = |address: &str| Want::Open(Target::Address(address.into()));
    assert_eq!(user.wants(), [open("https://example.com/1")]);
    // This is another one, so it was pressed again.
    user.keys("tab enter");
    assert_eq!(user.wants(), [open("https://example.com/2")]);
}

/// How high everything is, is only an estimate at first.
#[gpui::test]
fn the_end_of_the_scroll_bar_is_the_end(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        for _ in 0..30 {
            chat.prompt("Go");
            chat.say(&"many words ".repeat(300));
            chat.end(10);
        }
    });
    // Nobody has seen the end since the start of the app.
    user.keys("home");
    let position = user.position().unwrap();
    user.restart(30, &position);
    assert!(!user.is_following());
    user.update(|transcript, cx| {
        let height = transcript.bar.content_size().height - transcript.bounds.size.height;
        transcript.bar.set_offset(point(px(0.0), -height));
        cx.notify();
    });
    assert!(user.is_following());
}

/// The app changes what `source` reads, and says so while it's still at it.
#[gpui::test]
fn the_app_can_say_at_any_time_that_something_is_new(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| chat.prompt("Go"));
    let transcript = user.cx.update(|window, cx| {
        let chat = cx.new(|_| {
            let mut chat = Chat::default();
            chat.prompt("Go");
            chat
        });
        let read = chat.clone();
        let source: Source = Rc::new(move |cx, see| see(&read.read(cx).state));
        chat.update(cx, |chat, cx| {
            let document = Document::new(&chat.state);
            let transcript = cx.new(|cx| Transcript::new(document, source, cx));
            chat.say("Here I am.");
            for _ in 0..3 {
                transcript.update(cx, |transcript, cx| transcript.changed(cx));
            }
            window.refresh();
            transcript
        })
    });
    user.transcript = transcript.clone();
    user.around(|frame| frame.transcript = transcript);
    assert!(user.find("Here I am.").is_some());
}

/// If it couldn't be loaded what a question is about, the user can try again.
#[gpui::test]
fn a_question_can_be_loaded_again(cx: &mut TestAppContext) {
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
    let [want @ Want::Read(read)] = &wants[..] else {
        panic!("{wants:?}");
    };
    user.update(|transcript, cx| transcript.failed(want, "No connection".into(), cx));
    user.wait(1000);
    user.press("Load");
    assert_eq!(user.wants(), std::slice::from_ref(want));
    assert_eq!(user.button("Load"), None);
    let result = ResourceReadResult {
        data: json!({ "command": COMMAND }).to_string(),
        encoding: ContentEncoding::Utf8,
        content_type: None,
        size: None,
    };
    user.update(|transcript, cx| transcript.loaded(read, Ok(result), cx));
    assert!(user.find(COMMAND).is_some());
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

fn turns(chat: &mut Chat, count: usize) {
    for turn in 0..count {
        chat.prompt(&format!("Prompt {turn}."));
        long(chat, &format!("Reply {turn} line"), 12);
        chat.end(10);
    }
}

#[gpui::test]
fn a_restart_keeps_the_place(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| turns(chat, 30));
    assert_eq!(user.position(), None);
    user.keys("home");
    let text = "Reply 9 line 5.";
    while user.find(text).is_none() {
        user.scroll(200.0);
    }
    user.scroll(70.0);
    let place = user.place(text);
    let position = user.position().unwrap();

    // Everything is there, so the first picture is the right one.
    user.restart(30, &position);
    assert_eq!(user.place(text), place);
    assert_eq!(user.position(), Some(position.clone()));
    assert_eq!(user.wants(), []);

    // Only the newest turns are. It still knows where it's going until it's there.
    user.restart(3, &position);
    assert_eq!(user.position(), Some(position.clone()));
    assert_eq!(user.load_older(4), 5);
    assert_eq!(user.place(text), place);
    assert_eq!(user.position(), Some(position.clone()));

    // If the user doesn't want to wait, it doesn't jump away later.
    user.restart(3, &position);
    user.keys("end");
    assert_eq!(user.position(), None);
    user.scroll(-300.0);
    let line = user.place("Reply 29 line 5.");
    user.change(|chat| chat.load_older(30));
    assert_eq!(user.place("Reply 29 line 5."), line);

    // The turn at the top doesn't exist any more.
    user.wants();
    user.chat.borrow_mut().state.turns.remove(8);
    user.restart(3, &position);
    assert_eq!(user.load_older(10), 3);
    assert!(user.is_following());
    assert_eq!(user.position(), None);
}

#[gpui::test]
fn nothing_moves_when_the_host_comes_back(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| turns(chat, 30));
    user.keys("home");
    let text = "Reply 9 line 5.";
    while user.find(text).is_none() {
        user.scroll(200.0);
    }
    let place = user.place(text);
    let end = user.place("Reply 9 line 7.");
    user.drag(place, end);
    let selected = user.selected();
    assert!(selected.is_some());

    {
        let chat = &mut user.chat.borrow_mut();
        chat.prompt("Later");
        long(chat, "News", 3);
        chat.end(10);
    }
    user.open_again(10);
    for _ in 0..4 {
        assert_eq!(user.place(text), place);
        let wants = user.wants();
        assert!(matches!(wants[..], [Want::LoadOlder { .. }]), "{wants:?}");
        user.change(|chat| chat.load_older(4));
    }
    assert!(!user.is_behind());
    assert_eq!(user.place(text), place);
    assert_eq!(user.selected(), selected);
    assert_eq!(user.wants(), []);
    user.keys("end");
    assert!(user.find("News 2.").is_some());
}

/// Otherwise, nothing new would ever come.
#[gpui::test]
fn nobody_waits_forever_for_what_they_have_read(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| turns(chat, 30));
    let ends: [fn(&mut User, &Want); 5] = [
        |user, want| user.update(|transcript, cx| transcript.failed(want, "No".into(), cx)),
        |user, _| user.wait(10_000),
        |user, _| user.keys("end"),
        // This turn is there already.
        |user, _| {
            while user.find("Reply 27 line 5.").is_none() {
                user.scroll(200.0);
            }
        },
        // The old rows don't even know that the agent is working.
        |user, _| {
            user.chat.borrow_mut().prompt("Go");
            user.update(Transcript::stop);
            let wants = user.wants();
            assert!(matches!(wants[..], [Want::Stop { .. }, ..]), "{wants:?}");
        },
    ];
    for (index, end) in ends.into_iter().enumerate() {
        user.change(|chat| chat.load_older(30));
        user.keys("home");
        user.wants();
        user.open_again(5);
        let wants = user.wants();
        let [want] = &wants[..] else {
            panic!("{wants:?}");
        };
        assert!(user.is_behind() && user.find("Reply 0 line 1.").is_some());
        end(&mut user, want);
        user.wait(20);
        assert!(!user.is_behind(), "end {index}");
        assert_eq!(user.find("Reply 0 line 1."), None);
    }
}

#[gpui::test]
fn it_says_when_the_place_is_another_one(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        turns(chat, 5);
        chat.prompt("Go");
    });
    let count = Rc::new(RefCell::new(0));
    let (transcript, all) = (user.transcript.clone(), count.clone());
    user.cx.update(|_, cx| {
        cx.subscribe(&transcript, move |_, _: &Scrolled, _| {
            *all.borrow_mut() += 1
        })
        .detach();
    });
    let news = || std::mem::take(&mut *count.borrow_mut());
    user.change(|chat| long(chat, "New", 10));
    assert_eq!(news(), 0);
    user.scroll(-200.0);
    assert_eq!(news(), 1);
    user.change(|chat| long(chat, "Newer", 10));
    assert_eq!(news(), 0);
    user.press("end");
    assert_eq!(news(), 1);

    // It's on its way to a place that isn't loaded yet, and then the user doesn't want to wait.
    let position = {
        user.keys("home");
        user.position().unwrap()
    };
    user.chat.borrow_mut().forget_older(2);
    user.change(|_| {});
    user.wants();
    user.update(|transcript, cx| transcript.go_to(position.clone(), cx));
    news();
    assert_eq!(user.position(), Some(position.clone()));
    user.scroll(-10.0);
    assert_ne!(user.position(), Some(position));
    assert_eq!(news(), 1);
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

/// However small the window is, and whatever the link says about itself.
#[gpui::test]
fn the_start_of_an_address_is_always_visible(cx: &mut TestAppContext) {
    let title = "Good ".repeat(2_000);
    let link = format!("[a link](https://evil.example.com/a \"{title}\")");
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.say(&link);
        chat.end(10);
    });
    user.cx.simulate_resize(size(px(300.0), px(120.0)));
    user.keys("tab");
    let label = user.button("target").unwrap();
    assert!(label.top() >= px(0.0), "{label:?}");
    let link = user.place("a link");
    user.cx.simulate_mouse_move(link, None, Modifiers::none());
    let label = user.button("target").unwrap();
    assert!(label.top() >= px(0.0), "{label:?}");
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

    // An app can have its own button.
    user.change(|chat| {
        chat.stop(10);
        chat.prompt("Go on");
    });
    let turn = user.chat.borrow().turn().to_owned();
    user.update(|transcript, cx| transcript.set_shows_stop(false, cx));
    assert_eq!(user.button("Stop"), None);
    user.keys("tab enter");
    assert_eq!(user.wants(), []);
    for _ in 0..2 {
        user.update(|transcript, cx| transcript.stop(cx));
    }
    assert_eq!(user.wants(), [Want::Stop { turn }]);

    // The transcript doesn't know this turn yet.
    user.chat.borrow_mut().stop(10);
    user.chat.borrow_mut().prompt("Go on again");
    let turn = user.chat.borrow().turn().to_owned();
    user.update(|transcript, cx| transcript.stop(cx));
    assert_eq!(user.wants(), [Want::Stop { turn: turn.clone() }]);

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

/// Otherwise, two rows of the same box overlap or don't touch each other.
#[gpui::test]
fn rows_have_whole_pixels_on_every_screen(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        long(chat, "Before", 5);
        ask(chat);
    });
    for scale in [1.0, 1.25, 1.6, 2.0, 1.5] {
        user.cx.simulate_scale_factor_change(scale);
        user.around(|_| {});
        let heights: Vec<f32> = user.cx.update(|window, cx| {
            assert_eq!(window.scale_factor(), scale);
            let placed = user.transcript.read(cx).scroll.placed().iter();
            placed.map(|row| row.height * scale).collect()
        });
        let is_whole = |height: &f32| (height - height.round()).abs() < 0.001;
        assert!(heights.iter().all(is_whole), "{scale}: {heights:?}");
    }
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
}
