//! What has come of a turn: the line at its end, and the list behind it.

use super::*;
use crate::sample::outcome;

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
