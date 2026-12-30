//! Looking for a text in all of a chat.

use super::*;
use crate::{contents::Read, view::Progress};

impl User<'_> {
    pub fn look_for(&mut self, text: &str) {
        self.update(|transcript, cx| transcript.find(text, cx));
    }

    pub fn next(&mut self, is_next: bool) {
        self.update(|transcript, cx| transcript.find_next(is_next, cx));
    }

    pub fn end(&mut self) {
        self.update(Transcript::end_finding);
    }

    pub fn again(&mut self, text: &str, is_next: bool) {
        self.update(|transcript, cx| transcript.find_again(text, is_next, cx));
    }

    /// Selects a word with the mouse, and looks for that.
    fn look_for_word(&mut self, text: &str) -> Option<String> {
        let place = self.place(text);
        self.click_times(place, 2);
        let mut found = None;
        self.update(|transcript, cx| found = transcript.find_selected(cx));
        found
    }

    /// What the app says about it, such as `2 of 5`.
    fn progress(&mut self) -> String {
        let transcript = self.transcript.clone();
        let progress = self.cx.update(|_, cx| transcript.read(cx).found().cloned());
        let Some(progress) = progress else {
            return String::new();
        };
        let Progress {
            number,
            count,
            is_looking,
            is_partial,
            problem,
            ..
        } = progress;
        let more = if is_looking { " so far" } else { "" };
        let partial = if is_partial { ", not all" } else { "" };
        let problem = problem.map_or(String::new(), |problem| format!(", {problem}"));
        format!("{number} of {count}{more}{partial}{problem}")
    }

    fn is_idle(&mut self) -> bool {
        let transcript = self.transcript.clone();
        self.cx.update(|_, cx| {
            let finding = transcript.read(cx).finding.as_ref();
            finding.is_none_or(|finding| finding.is_idle())
        })
    }

    /// The text that's marked as the current hit, if that's visible.
    fn current_hit(&mut self) -> Option<String> {
        let transcript = self.transcript.clone();
        self.cx.update(|_, cx| {
            let transcript = transcript.read(cx);
            let finding = transcript.finding.as_ref()?;
            let rows = transcript.visible();
            let rows = transcript.document.rows()[rows].iter();
            let (row, at) = rows
                .filter_map(|row| Some((row, finding.marks(row).1?)))
                .next()?;
            let line = transcript.shared.texts.line_of(row.key, at.start)?;
            let bounds = transcript.bounds;
            let is_visible = bounds.top() <= line.start && line.end <= bounds.bottom();
            let texts = crate::select::texts(&row.content);
            let (start, text) = texts.iter().rfind(|(start, _)| *start <= at.start)?;
            let text = text.text();
            let line = text[..at.start - start]
                .rfind('\n')
                .map_or(0, |end| end + 1);
            let line = text[line..].lines().next()?;
            is_visible.then(|| line.to_owned())
        })
    }

    fn count_marks(&mut self) -> usize {
        let transcript = self.transcript.clone();
        self.cx.update(|_, cx| {
            let transcript = transcript.read(cx);
            let Some(finding) = &transcript.finding else {
                return 0;
            };
            let rows = transcript.document.rows()[transcript.visible()].iter();
            rows.map(|row| finding.marks(row).0.len()).sum()
        })
    }
}

fn pearls(chat: &mut Chat) {
    for turn in 0..5 {
        chat.prompt(&format!("Question {turn}"));
        long(chat, "Nothing", 20);
        chat.say(&format!("Pearl {turn}."));
        long(chat, "Something", 20);
        chat.end(1_000);
    }
}

#[test]
fn the_user_goes_from_hit_to_hit() {
    let mut cx = TestAppContext::single();
    let user = &mut User::new(&mut cx, pearls);
    assert!(user.is_following());
    // The last one is above the view, and that's the nearest.
    user.look_for("pearl");
    assert_eq!(user.progress(), "5 of 5");
    assert_eq!(user.current_hit().unwrap(), "Pearl 4.");
    assert!(!user.is_following());
    user.next(true);
    assert_eq!(user.progress(), "1 of 5");
    assert_eq!(user.current_hit().unwrap(), "Pearl 0.");
    user.next(true);
    user.next(true);
    user.next(false);
    assert_eq!(user.progress(), "2 of 5");
    assert_eq!(user.current_hit().unwrap(), "Pearl 1.");

    // What's on the screen already stays where it is.
    let place = user.position();
    user.look_for("pearl 1");
    assert_eq!(user.progress(), "1 of 1");
    assert_eq!((user.position(), user.count_marks()), (place.clone(), 1));
    // A letter less means the same as before.
    user.look_for("pearl ");
    assert_eq!((user.progress(), user.position()), ("2 of 5".into(), place));

    // At the end, the user is still there.
    let place = user.position();
    user.end();
    assert_eq!((user.position(), user.count_marks()), (place, 0));
    assert_eq!(user.selected().unwrap(), "Pearl ");
    assert_eq!(user.progress(), "");
    user.next(true);
    user.end();
}

#[test]
fn a_search_goes_on_after_it_was_closed() {
    let mut cx = TestAppContext::single();
    let user = &mut User::new(&mut cx, pearls);
    user.look_for("pearl");
    user.next(true);
    user.end();
    for (is_next, number) in [(true, 2), (true, 3), (false, 2), (false, 1), (false, 5)] {
        // They may have looked at what's around it.
        user.scroll(-900.0);
        user.again("pearl", is_next);
        assert_eq!(user.progress(), format!("{number} of 5"));
        let hit = format!("Pearl {}.", number - 1);
        assert_eq!(user.current_hit().unwrap(), hit);
        user.end();
    }
    // Whatever they had selected before, now they're here.
    user.look_for("question 2");
    user.end();
    user.update(|transcript, cx| transcript.go_to_end(cx));
    user.again("pearl", false);
    assert_eq!(user.progress(), "5 of 5");
}

#[test]
fn a_selected_word_is_where_a_search_starts() {
    let mut cx = TestAppContext::single();
    let user = &mut User::new(&mut cx, |chat| {
        chat.prompt("Go");
        chat.say("Pearl one\n\nPearl two\n\nPearl three\n\nPearl four");
    });
    assert_eq!(user.look_for_word("Pearl three").unwrap(), "Pearl");
    assert_eq!(user.progress(), "3 of 4");
    // It's marked instead.
    assert_eq!(user.selected(), None);
    user.next(true);
    assert_eq!(user.current_hit().unwrap(), "Pearl four");
    // It's the same text, but another place.
    assert_eq!(user.look_for_word("Pearl two").unwrap(), "Pearl");
    assert_eq!(user.progress(), "2 of 4");
    assert_eq!(user.look_for_word("two").unwrap(), "two");
    assert_eq!(user.progress(), "1 of 1");
}

#[test]
fn a_closed_call_is_only_open_while_the_user_looks_at_it() {
    let mut cx = TestAppContext::single();
    let user = &mut User::new(&mut cx, |chat| {
        chat.prompt("Go");
        for number in 0..6 {
            chat.command(
                &format!("cat {number}"),
                &format!("pearl {number}\n"),
                0,
                100,
            );
        }
        chat.say("Done.");
        chat.end(1_000);
    });
    let rows = |user: &mut User| {
        let transcript = user.transcript.clone();
        user.cx
            .update(|_, cx| transcript.read(cx).document.rows().len())
    };
    let closed = rows(user);
    user.look_for("pearl");
    assert_eq!(user.progress(), "1 of 6");
    assert_eq!(user.current_hit().unwrap(), "pearl 0");
    let open = rows(user);
    assert!(open > closed);
    // Without a hit, it's as before.
    user.look_for("pearl x");
    assert_eq!((user.progress(), rows(user)), ("0 of 0".into(), closed));
    user.look_for("pearl");
    for number in [1, 2, 3, 4, 5, 0] {
        user.next(true);
        assert_eq!(user.current_hit().unwrap(), format!("pearl {number}"));
        assert_eq!(rows(user), open);
    }
    // This one isn't in there.
    user.look_for("done");
    assert_eq!(
        (user.current_hit().unwrap(), rows(user)),
        ("Done.".into(), closed)
    );
    user.look_for("pearl 3");
    user.end();
    assert_eq!(rows(user), open);
    assert_eq!(user.selected().unwrap(), "pearl 3");
    // The next search doesn't know anything about it.
    user.look_for("done");
    assert_eq!(rows(user), open);
}

#[test]
fn a_hit_is_visible_wherever_it_is_in_its_row() {
    let mut cx = TestAppContext::single();
    let words = |count: usize| vec!["word"; count].join(" ");
    let user = &mut User::new(&mut cx, |chat| {
        chat.prompt("Go");
        // Several times as high as the view.
        chat.say(&format!(
            "{} first {} second {}",
            words(900),
            words(1_500),
            words(700)
        ));
        let lines: Vec<String> = (0..300)
            .map(|line| format!("line {line} {}", words(line % 40)))
            .collect();
        chat.say(&format!("```\n{}\n```", lines.join("\n")));
        chat.command("run", &lines.join("\n"), 0, 100);
        chat.say("Done.");
    });
    for text in [
        "first",
        "second",
        "line 7 ",
        "line 119 ",
        "line 200 ",
        "line 299 ",
    ] {
        user.look_for(text);
        let is_text = text.trim_end();
        let hit = user.current_hit();
        assert!(hit.is_some_and(|hit| hit.contains(is_text)), "{text}");
        user.next(true);
        assert!(user.current_hit().is_some(), "{text}");
    }
}

#[test]
fn everything_is_loaded_to_look_for_something() {
    let mut cx = TestAppContext::single();
    let user = &mut User::new(&mut cx, |chat| {
        pearls(chat);
        chat.forget_older(1);
    });
    assert_eq!(user.wants(), []);
    user.look_for("pearl");
    assert_eq!(user.progress(), "1 of 1 so far");
    let place = user.position();
    // It goes on without anything that the user would have to do.
    assert_eq!(user.load_older(1), 4);
    user.wait(300);
    assert_eq!(user.progress(), "5 of 5");
    assert_eq!(user.current_hit().unwrap(), "Pearl 4.");
    assert_eq!(user.position(), place);
    user.next(true);
    assert_eq!(user.current_hit().unwrap(), "Pearl 0.");
    user.end();
    assert_eq!(user.wants(), []);
}

/// Only some of them at once, and only if somebody looks for something.
#[test]
fn large_outputs_are_loaded_to_look_for_something() {
    let mut cx = TestAppContext::single();
    let user = &mut User::new(&mut cx, |chat| {
        chat.prompt("Go");
        for number in 0..10 {
            let id = chat.plan("shell");
            chat.run(
                &id,
                &format!("Run {number}"),
                json!({ "command": number.to_string() }),
            );
            chat.finish_large(&id, &format!("x:/{number}"), 5_000);
        }
        long(chat, "Nothing", 30);
        chat.end(1_000);
    });
    let result = |read: &Read| ResourceReadResult {
        data: format!(
            "{}\nPearl of {}.\n{}",
            "a\n".repeat(20),
            read.uri,
            "b\n".repeat(20)
        ),
        encoding: ContentEncoding::Utf8,
        content_type: None,
        size: None,
    };
    assert_eq!(user.wants(), []);
    user.look_for("pearl");
    assert_eq!(user.progress(), "0 of 0 so far");
    let mut count = 0;
    loop {
        let wants = user.wants();
        if wants.is_empty() {
            break;
        }
        assert!(wants.len() <= 6);
        for want in wants {
            let Want::ReadForSearch(read) = want else {
                panic!("{want:?}");
            };
            // One of them can't be read.
            let result = match &*read.uri {
                "x:/3" => Err("Lost".into()),
                _ => Ok(result(&read)),
            };
            user.update(|transcript, cx| transcript.read_for_search(&read, result, cx));
            count += 1;
        }
    }
    assert_eq!(count, 10);
    user.wait(300);
    assert_eq!(user.progress(), "9 of 9, not all");
    // The call is open now, and what's in there has to come for the rows, too.
    assert_eq!(user.current_hit(), None);
    let [Want::Read(read)] = &user.wants()[..] else {
        panic!("it isn't loaded");
    };
    user.update(|transcript, cx| transcript.loaded(read, Ok(result(read)), cx));
    assert_eq!(user.current_hit().unwrap(), "Pearl of x:/9.");
    user.wait(300);
    assert_eq!(user.progress(), "9 of 9, not all");
    assert_eq!(user.wants(), []);
}

#[test]
fn the_first_hit_may_come_with_older_turns() {
    let mut cx = TestAppContext::single();
    let user = &mut User::new(&mut cx, |chat| {
        pearls(chat);
        chat.forget_older(1);
    });
    user.look_for("pearl 1");
    assert_eq!(user.progress(), "0 of 0 so far");
    assert!(user.is_following());
    user.load_older(1);
    user.wait(300);
    assert_eq!(user.progress(), "1 of 1");
    assert_eq!(user.current_hit().unwrap(), "Pearl 1.");

    // Nobody is taken away from something else that they've gone to in the meantime.
    user.end();
    user.update(|transcript, cx| transcript.go_to_end(cx));
    user.change(|chat| chat.forget_older(1));
    user.look_for("pearl 1");
    user.scroll(-200.0);
    let place = user.position();
    user.load_older(1);
    user.wait(300);
    assert_eq!((user.progress(), user.position()), ("1 of 1".into(), place));
    assert_eq!(user.current_hit(), None);
    user.next(true);
    assert_eq!(
        (user.progress(), user.current_hit().unwrap()),
        ("1 of 1".into(), "Pearl 1.".into())
    );
}

/// The first hit that's known isn't the first one of the chat, so nobody gets from there to the last.
#[test]
fn whoever_goes_up_waits_for_older_turns() {
    let mut cx = TestAppContext::single();
    let user = &mut User::new(&mut cx, |chat| {
        pearls(chat);
        chat.forget_older(2);
    });
    user.look_for("pearl");
    user.next(false);
    assert_eq!(user.progress(), "1 of 2 so far");
    let place = user.position();
    user.next(false);
    assert_eq!(
        (user.progress(), user.position()),
        ("0 of 2 so far".into(), place)
    );
    user.load_older(1);
    user.wait(300);
    assert_eq!(user.progress(), "3 of 5");
    assert_eq!(user.current_hit().unwrap(), "Pearl 2.");
}

/// After that, only the newest turns are there at first.
#[test]
fn a_search_goes_on_when_the_host_comes_back() {
    let mut cx = TestAppContext::single();
    let user = &mut User::new(&mut cx, pearls);
    user.look_for("pearl");
    user.next(true);
    user.next(true);
    let place = user.position();
    user.open_again(1);
    assert!(user.load_older(1) >= 3);
    user.wait(300);
    assert_eq!((user.progress(), user.position()), ("2 of 5".into(), place));
    user.next(true);
    assert_eq!(user.current_hit().unwrap(), "Pearl 2.");

    // Whoever is at the end stays there, but still wants to know how many there are.
    user.update(|transcript, cx| transcript.go_to_end(cx));
    user.open_again(1);
    assert_eq!(user.load_older(1), 4);
    user.wait(300);
    assert!(user.is_following());
    assert_eq!(user.progress(), "5 of 5");
}

#[test]
fn older_turns_that_cant_be_loaded_are_tried_again() {
    let mut cx = TestAppContext::single();
    let user = &mut User::new(&mut cx, |chat| {
        pearls(chat);
        chat.forget_older(2);
    });
    user.look_for("pearl");
    let wants = user.wants();
    user.update(|transcript, cx| transcript.failed(&wants[0], "Lost".into(), cx));
    user.wait(300);
    assert_eq!(user.progress(), "2 of 2, Lost");
    assert_eq!(user.wants(), []);
    user.next(true);
    assert_eq!(user.progress(), "1 of 2 so far");
    assert_eq!(user.load_older(10), 1);
    user.wait(300);
    assert_eq!(user.progress(), "4 of 5");
}

/// The hits of the first letters lead somewhere, but there's nothing with all of them.
#[test]
fn whoever_finds_nothing_is_where_they_were() {
    let mut cx = TestAppContext::single();
    let user = &mut User::new(&mut cx, pearls);
    for text in ["p", "pe", "pearl", "pearls"] {
        user.look_for(text);
    }
    assert_eq!(user.progress(), "0 of 0");
    assert!(user.is_following());
    user.end();
    assert!(user.is_following());

    user.scroll(-900.0);
    let place = user.position();
    user.look_for("question 0");
    assert_ne!(user.position(), place);
    user.look_for("question 9");
    assert_eq!(user.position(), place);
    // If they've found something, they stay there.
    user.look_for("question 0");
    user.look_for("");
    assert_eq!(user.progress(), "");
    assert_ne!(user.position(), place);
    let place = user.position();
    user.end();
    assert_eq!(user.position(), place);

    // Whoever begins again is fine with where they are.
    user.update(|transcript, cx| transcript.go_to_end(cx));
    user.look_for("question 0");
    let place = user.position();
    user.update(|transcript, _| transcript.find_from_here());
    user.look_for("pearl");
    assert_eq!(user.progress(), "1 of 5");
    assert_ne!(user.position(), place);
    user.look_for("pearls");
    assert_eq!(user.position(), place);
}

#[test]
fn a_search_goes_on_while_the_agent_writes() {
    let mut cx = TestAppContext::single();
    let user = &mut User::new(&mut cx, |chat| {
        pearls(chat);
        chat.prompt("More");
    });
    let id = user.chat.borrow_mut().say("One pearl.");
    user.change(|_| {});
    user.look_for("pearl");
    assert_eq!(user.progress(), "6 of 6");
    let place = user.position();
    for number in 0..40 {
        user.change(|chat| chat.more(&id, &format!("\n\nThe pearl {number} of many.")));
    }
    user.wait(300);
    assert_eq!(user.progress(), "6 of 46");
    assert_eq!(
        (user.position(), user.current_hit().unwrap()),
        (place, "One pearl.".into())
    );
    // As soon as nothing happens any more, there's nothing to do.
    user.change(|chat| chat.end(1_000));
    user.wait(300);
    assert!(user.is_idle());
}
