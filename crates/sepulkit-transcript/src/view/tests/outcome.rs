//! What has come of a turn: the line at its end, and the list behind it.

use super::*;
use sepulkit_link::changes::{Summary, Undid};

use crate::{sample::outcome, undo};

impl User<'_> {
    /// The host answers everything that the transcript wants to read.
    fn answer_reads(&mut self) -> usize {
        let wants = self.wants();
        for want in &wants {
            let Want::Read(read) = want else {
                panic!("{want:?}");
            };
            let content = outcome::content(&read.uri).unwrap();
            self.update(|transcript, cx| transcript.loaded(read, Ok(content), cx));
        }
        wants.len()
    }

    fn resize(&mut self, width: f32, height: f32) {
        self.cx.simulate_resize(size(px(width), px(height)));
        self.cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn a_note_that_has_no_room_comes_below(cx: &mut TestAppContext) {
    let end = |chat: &mut Chat, note: &str| {
        chat.prompt("Go");
        chat.outcome(&outcome::summary("2 files changed +31 −6", note));
        chat.end(1_000);
    };
    let mut user = User::new(cx, |chat| end(chat, "then `cargo test` passed"));
    // Above and below the title, and how high it is.
    let mut place = |width: f32| {
        user.resize(width, 600.0);
        let (title, note) = (user.place("2 files changed"), user.button("note").unwrap());
        assert!(note.right() <= px(width), "{note:?}");
        (
            note.top() < title.y,
            note.bottom() > title.y,
            note.size.height,
        )
    };
    let (.., line) = place(1_400.0);
    assert_eq!(place(1_400.0), (true, true, line));
    assert_eq!(place(420.0), (false, true, line));

    // All of it is there, however long it is.
    user.change(|chat| {
        end(
            chat,
            "then `cargo clippy` passed, but `cargo test --workspace` ran before the last change",
        )
    });
    let note = user.button("note").unwrap();
    assert!(note.size.height > line * 2.0, "{note:?}");
}

/// Somebody has opened a call before that, and hasn't moved the view since then.
#[gpui_kit::test]
fn what_arrives_for_something_else_doesnt_move_the_end_away(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        let id = chat.plan("shell");
        chat.run(&id, "Run make", json!({ "command": "make" }));
        chat.finish_large(&id, "example:/output-of-test", 9_000);
        chat.say("Done.");
        chat.end(1_000);
    });
    let call = user.place("make");
    user.click(call);
    let output = user.wants();
    assert!(user.is_following());
    user.change(|chat| {
        (0..9).for_each(|_| {
            chat.prompt("Go");
            chat.say("Done.");
            chat.end(1_000);
        });
        chat.prompt("Go");
        chat.outcome(&Summary {
            is_looking: true,
            ..outcome::summary("Looking at what has changed", "")
        });
        chat.end(1_000);
    });
    assert!(user.is_following());
    let note =
        "then `cargo clippy` passed, but `cargo test --workspace` ran before the last change";
    let list = json!({ "summary": { "title": "1 file changed", "note": note, "list": "example:/changes" } });
    let list = || ResourceReadResult {
        data: list.to_string(),
        encoding: ContentEncoding::Utf8,
        content_type: None,
        size: None,
    };
    let wants = user.wants();
    let [Want::Read(read)] = &wants[..] else {
        panic!("{wants:?}");
    };
    user.update(|transcript, cx| transcript.loaded(read, Ok(list()), cx));
    assert!(user.find("1 file changed").is_some() && user.is_following());

    // The output arrives late. By then, nobody sees the call any more.
    let [Want::Read(read)] = &output[..] else {
        panic!("{output:?}");
    };
    let content = outcome::content(&read.uri).unwrap();
    user.update(|transcript, cx| transcript.loaded(read, Ok(content), cx));
    assert!(user.find("1 file changed").is_some() && user.is_following());
}

/// Usually, the line is the last thing on the screen. So the list would open below that.
#[gpui_kit::test]
fn the_list_becomes_visible_when_it_arrives(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        (0..9).for_each(|_| {
            chat.prompt("Go");
            chat.say("Done.");
            chat.end(1_000);
        });
        outcome::drafts(chat);
    });
    assert!(user.is_following());
    let line = user.place("4 files changed");
    user.click(line);
    assert!(user.find("All changes of this session").is_none());
    assert_eq!(user.answer_reads(), 1);
    assert!(user.find("4 files changed").is_some());
    let last = user.place("All changes of this session");

    // A long one only takes half of the view, and whoever goes on in the meantime isn't disturbed.
    user.click(last);
    let before = user.place("All changes of this session");
    user.scroll(-30.0);
    assert_eq!(user.answer_reads(), 1);
    let after = user.place("All changes of this session");
    assert!(
        (after.y - before.y - px(30.0)).abs() < px(1.0),
        "{before:?} {after:?}"
    );
}

/// A turn has changed two places in a file, and everybody can see them.
fn with_changes(cx: &mut TestAppContext) -> User<'_> {
    let mut user = User::new(cx, outcome::drafts);
    user.resize(1_000.0, 600.0);
    for (line, reads) in [("4 files changed", 1), ("crates/desktop/src/store.rs", 0)] {
        let line = user.place(line);
        user.click(line);
        assert_eq!(user.answer_reads(), reads);
    }
    user
}

/// What the host has to do now.
#[track_caller]
fn wish(user: &mut User) -> undo::Order {
    match &user.wants()[..] {
        [Want::Undo(order)] => order.clone(),
        wants => panic!("{wants:?}"),
    }
}

/// As soon as the host has answered, the way back is in the same place, however long the line above is now. Whoever clicks
/// twice or holds the key down doesn't mean that.
#[gpui_kit::test]
fn a_second_click_does_not_put_it_back(cx: &mut TestAppContext) {
    let mut user = with_changes(cx);
    // The button that's found is the one of the second change.
    let button = user.middle("Undo") - user.place("fn write") + user.place("pub fn save_soon");
    user.click(button);
    let order = wish(&mut user);
    assert!(!order.params(String::new()).puts_back);
    user.change(|chat| {
        let new = Summary {
            list: "example:/changes?1".into(),
            ..outcome::summary("4 files changed", "a part was taken back")
        };
        assert!(new.put_into(&mut chat.state));
    });
    assert_eq!(user.answer_reads(), 1);
    let done = Undid::Done {
        text: "Took back one change.".into(),
        list: None,
    };
    user.update(|transcript, cx| transcript.undone(&order, Ok(done), cx));
    user.click_times(button, 2);
    assert_eq!(user.wants(), []);
    user.click_times(button, 1);
    let order = wish(&mut user);
    assert!(order.params(String::new()).puts_back);

    let stopped = |user: &mut User| {
        let text = "Somebody has changed it since.".into();
        let stopped = Undid::Stopped { text, lines: None };
        user.update(|transcript, cx| transcript.undone(&order, Ok(stopped), cx));
    };
    stopped(&mut user);
    let spot = Some((order.key, Spot::Undo));
    user.update(|transcript, cx| transcript.set_current(spot, cx));
    user.keys("enter");
    wish(&mut user);
    stopped(&mut user);
    for _ in 0..10 {
        user.wait(30);
        user.keys("enter");
    }
    assert_eq!(user.wants(), []);
    user.wait(3_000);
    user.keys("enter");
    wish(&mut user);
}

/// The button may be the last thing in the view. Nobody should have to look for the question then.
#[gpui_kit::test]
fn a_question_becomes_visible_as_a_whole(cx: &mut TestAppContext) {
    let mut user = with_changes(cx);
    let button = user.button("Undo").unwrap();
    user.resize(1_000.0, f32::from(button.bottom()) + 10.0);
    let button = user.middle("Undo");
    user.click(button);
    let order = wish(&mut user);
    let text = "It has changed while `cargo fmt` ran. ".repeat(9);
    user.update(|transcript, cx| transcript.undone(&order, Ok(Undid::Asks { text }), cx));
    let (start, end) = (user.place("It has changed"), user.button("Leave").unwrap());
    let height = user.cx.update(|window, _| window.viewport_size().height);
    assert!(
        start.y > px(0.0) && end.bottom() <= height,
        "{start:?} {end:?}"
    );
    assert!(start.y < button.y, "{start:?} {button:?}");
}
