use super::*;
use crate::{
    content::{File, Part},
    fragment::Picture,
    suggest::{Choice, Trigger},
    testing::{Font, Random, document, image, marked, rounds},
};

/// Ten characters wide and four rows high.
fn field(text: &str) -> Field<Font> {
    let mut field = Field::new(Font::default());
    *field.desk.document_mut() = document(text);
    field.show(10., 4.);
    field.take_events();
    field
}

fn text(field: &Field<Font>) -> String {
    marked(field.document())
}

#[track_caller]
fn check(before: &str, commands: &[Command], after: &str) {
    let mut field = field(before);
    for command in commands {
        assert!(field.run(*command), "{command:?}");
        field.show(10., 4.);
    }
    assert_eq!(text(&field), after, "{commands:?}");
}

fn go(to: To) -> Command {
    Command::Move(to)
}

fn select(to: To) -> Command {
    Command::Select(to)
}

fn sent(field: &mut Field<Font>) -> Vec<Outgoing> {
    let events = field.take_events().into_iter();
    let sent = events.filter_map(|event| match event {
        Event::Send(outgoing) => Some(outgoing),
        _ => None,
    });
    sent.collect()
}

fn query(field: &mut Field<Font>) -> Query {
    let events = field.take_events().into_iter();
    let mut queries = events.filter_map(|event| match event {
        Event::Query(query) => Some(query),
        _ => None,
    });
    queries.next_back().expect("a list is open")
}

fn file(name: &str) -> Suggestion {
    Suggestion {
        label: name.into(),
        detail: String::new(),
        choice: Choice::File(File {
            path: name.into(),
            label: name.into(),
            is_here: false,
        }),
    }
}

fn command(name: &str) -> Suggestion {
    Suggestion {
        label: name.into(),
        detail: String::new(),
        choice: Choice::Text(name.into()),
    }
}

fn plain(text: &str) -> Option<Copied> {
    Some(Copied {
        plain: text.into(),
        ..Copied::default()
    })
}

fn image_chip() -> Chip {
    Chip::Image(Picture::loading(None).into())
}

#[test]
fn keys_move_the_cursor() {
    for (before, to, after) in [
        ("ab‸c", To::Left, "a‸bc"),
        ("ab‸c", To::Right, "abc‸"),
        ("‸abc", To::Left, "‸abc"),
        ("a\n‸b", To::Left, "a‸\nb"),
        ("one two‸", To::WordLeft, "one ‸two"),
        ("‸one two", To::WordRight, "one ‸two"),
        ("abc\nab‸c", To::Up, "ab‸c\nabc"),
        ("ab‸c\nabc", To::Down, "abc\nab‸c"),
        // Beyond the first and the last row, there's still the start and the end.
        ("ab‸c", To::Up, "‸abc"),
        ("a‸bc", To::Down, "abc‸"),
        ("one two three f‸our", To::RowStart, "one two ‸three four"),
        ("one t‸wo three four", To::RowEnd, "one two ‸three four"),
        ("a\nbc‸", To::ParagraphUp, "a\n‸bc"),
        ("a\n‸bc", To::ParagraphUp, "‸a\nbc"),
        ("‸a\nbc", To::ParagraphDown, "a\n‸bc"),
        ("a\n‸bc", To::ParagraphDown, "a\nbc‸"),
        ("a\nb‸", To::Start, "‸a\nb"),
        ("a‸\nb", To::End, "a\nb‸"),
        // The arrows only go to the edge of a selection.
        ("a«bc»d", To::Left, "a‸bcd"),
        ("a»bc«d", To::Right, "abc‸d"),
        // Text that runs from right to left does so for the keys as well.
        ("אב‸ג", To::Left, "אבג‸"),
        ("אב‸ג", To::Right, "א‸בג"),
        ("א«ב»ג", To::Left, "אב‸ג"),
        ("אב ‸גד", To::WordRight, "‸אב גד"),
    ] {
        check(before, &[go(to)], after);
    }
}

#[test]
fn shift_selects() {
    for (before, to, after) in [
        ("ab‸c", To::Left, "a»b«c"),
        ("a»b«c", To::Right, "ab‸c"),
        ("a«b»c", To::Right, "a«bc»"),
        ("ab‸c", To::Up, "»ab«c"),
        ("a\n‸b\nc", To::End, "a\n«b\nc»"),
    ] {
        check(before, &[select(to)], after);
    }
    check("a‸b", &[Command::SelectAll], "«ab»");
}

#[test]
fn up_and_down_remember_where_the_cursor_came_from() {
    let down = go(To::Down);
    check("abcd‸ef\nab\nabcdef", &[down, down], "abcdef\nab\nabcd‸ef");
    let left = go(To::Left);
    check(
        "abcd‸ef\nab\nabcdef",
        &[down, left, down],
        "abcdef\nab\na‸bcdef",
    );
    // The end of a row is a place of its own.
    let end = go(To::RowEnd);
    check(
        "‸one two three\nabcdefgh",
        &[end, down],
        "one two three‸\nabcdefgh",
    );
}

#[test]
fn a_page_is_as_high_as_the_view() {
    let lines = |cursor: usize| {
        let lines = (0..9).map(|line| format!("{}{line}", if line == cursor { "‸" } else { "" }));
        lines.collect::<Vec<_>>().join("\n")
    };
    check(&lines(1), &[go(To::PageDown)], &lines(4));
    check(&lines(7), &[go(To::PageUp)], &lines(4));
    let down = go(To::PageDown);
    check(&lines(1), &[down, down, down, down], &(lines(9) + "‸"));
}

#[test]
fn enter_sends_and_shift_enter_doesnt() {
    let mut field = field("a‸");
    field.run(Command::ShiftEnter);
    assert_eq!(text(&field), "a\n‸");
    field.type_text("b");
    assert!(field.run(Command::Enter));
    assert_eq!(text(&field), "‸");
    let sent = sent(&mut field);
    assert_eq!(sent[0].prompt, "a\nb".into());
    assert_eq!(sent[0].replaces, None);
}

#[test]
fn enter_and_shift_enter_can_be_switched() {
    let mut field = field("a‸");
    field.set_enter_sends(false);
    field.run(Command::Enter);
    assert_eq!(text(&field), "a\n‸");
    field.type_text("b");
    field.run(Command::ShiftEnter);
    assert_eq!(sent(&mut field).len(), 1);
    field.type_text("c");
    field.run(Command::Send);
    assert_eq!(sent(&mut field).len(), 1);
}

#[test]
fn enter_starts_a_new_line_in_code() {
    for (before, after) in [
        ("```rust‸", "```rust\n‸\n```"),
        ("```\na‸\n```", "```\na\n‸\n```"),
        ("```‸\n```", "```\n‸\n```"),
    ] {
        check(before, &[Command::Enter], after);
    }
    for before in ["```\na\n```‸", "```\na\n```\nb‸", "`a‸`"] {
        let mut field = field(before);
        field.run(Command::Enter);
        assert_eq!(sent(&mut field).len(), 1, "{before:?}");
    }
    let mut field = field("```\na‸\n```");
    field.run(Command::Send);
    assert_eq!(sent(&mut field).len(), 1);
}

#[test]
fn keys_without_a_meaning_are_left_to_others() {
    let mut field = field("a‸");
    assert!(!field.run(Command::Escape));
    assert!(!field.run(Command::Tab));
    assert!(!field.run(Command::ShiftTab));
    check("- a\n- b‸", &[Command::Tab], "- a\n  - b‸");
}

#[test]
fn earlier_prompts_come_with_the_up_arrow() {
    let mut field = field("");
    field.set_earlier(vec!["one".into(), "two\nrows".into()]);
    field.run(go(To::Up));
    assert_eq!(text(&field), "two\nrows‸");
    field.run(go(To::Up));
    assert_eq!(text(&field), "one‸");
    field.run(go(To::Down));
    field.run(go(To::Left));
    field.run(go(To::Up));
    assert_eq!(text(&field), "two‸\nrows");
}

#[test]
fn a_file_can_be_mentioned_with_the_keyboard_alone() {
    let mut field = field("see ‸");
    field.type_text("@");
    field.type_text("m");
    let query = query(&mut field);
    assert_eq!(
        (query.trigger, query.text.as_str()),
        (Trigger::Mention, "m")
    );
    field.answer(query.id, vec![file("main.rs"), file("mod.rs")], true);
    assert!(field.run(go(To::Down)));
    assert!(field.run(Command::Enter));
    assert_eq!(text(&field), "see \u{fffc} ‸");
    let prompt = field.draft().prompt;
    let Part::File(file) = &prompt.parts[1] else {
        panic!("{prompt:?}");
    };
    assert_eq!(file.path, "mod.rs");
    // One step back, and the list is still the user's choice.
    field.run(Command::Undo);
    assert_eq!(text(&field), "see @m‸");
}

#[test]
fn a_choice_before_a_space_doesnt_add_another_one() {
    let mut field = field("see ‸ now");
    field.type_text("@");
    let id = query(&mut field).id;
    field.answer(id, vec![file("a")], true);
    field.run(Command::Tab);
    assert_eq!(text(&field), "see \u{fffc} ‸now");
}

#[test]
fn escape_closes_the_list_first() {
    let mut field = field("");
    field.type_text("@");
    assert!(field.run(Command::Escape));
    assert!(field.suggestions().list().is_none());
    assert!(!field.run(Command::Escape));
}

#[test]
fn a_complete_command_is_sent_at_once() {
    let mut field = field("");
    field.type_text("/review");
    let id = query(&mut field).id;
    field.answer(id, vec![command("/review"), command("/reviewers")], true);
    field.run(Command::Enter);
    assert_eq!(sent(&mut field)[0].prompt, "/review".into());

    field.type_text("/rev");
    let id = query(&mut field).id;
    field.answer(id, vec![command("/review")], true);
    field.run(Command::Enter);
    assert_eq!(text(&field), "/review ‸");
    assert_eq!(sent(&mut field), []);
}

#[test]
fn enter_waits_for_a_list_that_isnt_there_yet() {
    let mut field = field("");
    field.type_text("@m");
    let id = query(&mut field).id;
    assert!(field.run(Command::Enter));
    assert_eq!(sent(&mut field), []);
    field.answer(id, vec![], false);
    field.answer(id, vec![file("main.rs")], false);
    assert_eq!(text(&field), "\u{fffc} ‸");

    // Whoever doesn't want to wait presses it again.
    field.type_text("@x");
    field.run(Command::Enter);
    field.run(Command::Enter);
    assert_eq!(sent(&mut field).len(), 1);
}

#[test]
fn enter_while_nothing_is_found_sends() {
    let mut field = field("");
    field.type_text("@x");
    let id = query(&mut field).id;
    field.answer(id, vec![], true);
    field.run(Command::Enter);
    assert_eq!(sent(&mut field).len(), 1);
}

#[test]
fn typing_goes_on_with_the_next_query() {
    let mut field = field("");
    field.type_text("@m");
    let first = query(&mut field).id;
    field.run(Command::Enter);
    field.type_text("a");
    let second = query(&mut field).id;
    field.answer(first, vec![file("m")], true);
    field.answer(second, vec![file("main.rs")], true);
    assert_eq!(text(&field), "@ma‸");
}

#[test]
fn the_mouse_selects_characters_words_and_lines() {
    let drags = |clicks: usize, from: (f32, f32), to: (f32, f32)| {
        let mut field = field("one two\nthree four\nfive");
        field.press(from.0, from.1, clicks, false);
        assert!(!field.drag(to.0, to.1));
        field.release();
        assert!(!field.drag(0., 0.));
        text(&field)
    };
    let (two, four) = ((5.2, 0.5), (7.2, 1.5));
    assert_eq!(drags(1, two, two), "one t‸wo\nthree four\nfive");
    assert_eq!(drags(1, two, four), "one t«wo\nthree f»our\nfive");
    assert_eq!(drags(1, four, two), "one t»wo\nthree f«our\nfive");
    assert_eq!(drags(2, two, two), "one «two»\nthree four\nfive");
    assert_eq!(drags(2, two, four), "one «two\nthree four»\nfive");
    assert_eq!(drags(2, four, two), "one »two\nthree four«\nfive");
    assert_eq!(drags(3, four, four), "one two\n«three four\n»five");
    assert_eq!(drags(3, four, two), "»one two\nthree four\n«five");
}

#[test]
fn a_click_with_shift_selects_up_to_there() {
    let mut field = field("one ‸two");
    field.press(1.1, 0.5, 1, true);
    assert_eq!(text(&field), "o»ne «two");
    field.press(6.1, 0.5, 1, true);
    assert_eq!(text(&field), "one «tw»o");
}

#[test]
fn a_click_on_a_chip_selects_it() {
    let mut field = field("ab‸c");
    field.insert_chips(vec![image_chip()]);
    assert_eq!(text(&field), "ab \u{fffc} ‸c");
    // Chips are five wide in the font of the tests.
    field.press(6., 0.5, 1, false);
    assert_eq!(text(&field), "ab «\u{fffc}» c");
    field.press(3.2, 0.5, 1, false);
    assert_eq!(text(&field), "ab ‸\u{fffc} c");
    field.press(6., 0.5, 2, false);
    assert_eq!(text(&field), "ab «\u{fffc}» c");
}

#[test]
fn a_click_for_the_menu_keeps_the_selection_only_if_its_inside() {
    let mut field = field("«ab»cd");
    field.press_for_menu(0.5, 0.5);
    assert_eq!(text(&field), "«ab»cd");
    field.press_for_menu(3.1, 0.5);
    assert_eq!(text(&field), "abc‸d");
}

#[test]
fn dragging_below_the_view_scrolls() {
    let mut field = field(&"line\n".repeat(20));
    field.run(go(To::Start));
    field.show(10., 4.);
    field.press(2.1, 0.5, 1, false);
    let mut steps = 0;
    while field.document().head() < 60 {
        assert!(field.drag(2.1, 7.));
        steps += 1;
        assert!(steps < 100);
    }
    assert!(steps > 5);
    assert_eq!(field.document().selection().anchor, 2);
    assert!(!field.drag(2.1, 2.));
}

#[test]
fn the_cursor_stays_in_view_while_it_moves() {
    let mut field = field(&"some words that need several rows\n".repeat(20));
    let mut random = Random::new(3);
    for _ in 0..200 {
        let to = random.one_of(&[
            To::Up,
            To::Down,
            To::PageUp,
            To::Left,
            To::End,
            To::PageDown,
        ]);
        field.run(go(to));
        field.show(10., 4.);
        let (_, y) = field.locate_cursor();
        assert!((-0.001..=3.001).contains(&y), "{y}");
        if random.below(4) == 0 {
            field.scroll(random.below(20) as f32 - 10.);
        }
    }
}

#[test]
fn a_smaller_view_still_shows_the_cursor_but_scrolling_away_is_fine() {
    let mut field = field(&"line\n".repeat(20));
    field.show(10., 2.);
    assert!((0. ..=1.).contains(&field.locate_cursor().1));
    field.scroll(-9.);
    field.show(10., 2.);
    field.show(9., 1.);
    assert!(field.locate_cursor().1 > 5.);
}

#[test]
fn a_long_paste_becomes_a_chip_that_can_be_unfolded() {
    let long = "line\n".repeat(41);
    for (pasted, is_plain, expected) in [
        ("line\n".repeat(40), false, "line\n".repeat(40)),
        (long.clone(), false, "\u{fffc}".into()),
        (long.clone(), true, long.clone()),
        ("x".repeat(4_001), false, "\u{fffc}".into()),
    ] {
        let mut field = field("a‸b");
        let mark = field.start_paste();
        field.paste(mark, plain(&pasted), is_plain);
        assert_eq!(text(&field), format!("a{expected}‸b"));
    }
    let mut field = field("a‸b");
    let mark = field.start_paste();
    field.paste(mark, plain(&long), false);
    assert_eq!(field.draft().prompt.plain_text(), format!("a{long}b"));
    assert!(!field.unfold(0));
    assert!(field.unfold(1));
    assert_eq!(text(&field), format!("a{long}‸b"));
}

#[test]
fn formatting_is_kept_except_in_code() {
    let pasted = || {
        Some(Copied {
            plain: "bold".into(),
            markdown: Some("**bold**".into()),
            original: None,
        })
    };
    for (before, is_plain, after) in [
        ("‸", false, "**bold**‸"),
        ("‸", true, "bold‸"),
        ("```\n‸", false, "```\nbold‸"),
    ] {
        let mut field = field(before);
        let mark = field.start_paste();
        field.paste(mark, pasted(), is_plain);
        assert_eq!(text(&field), after);
    }
}

#[test]
fn chips_survive_copy_and_paste() {
    let mut original = Fragment::from_text("see ");
    original.push(Fragment::from_chip(Chip::file("a/b.rs")));
    let pasted = Copied {
        plain: original.to_plain_text(),
        markdown: None,
        original: Some(original),
    };
    let mut field = field("‸");
    let mark = field.start_paste();
    field.paste(mark, Some(pasted.clone()), false);
    assert_eq!(text(&field), "see \u{fffc}‸");
    let mark = field.start_paste();
    field.paste(mark, Some(pasted), true);
    assert_eq!(text(&field), "see \u{fffc}see a/b.rs‸");
}

#[test]
fn a_slow_paste_keeps_its_place_and_sending_waits_for_it() {
    let mut field = field("a ‸");
    let mark = field.start_paste();
    field.type_text(" b");
    assert!(field.run(Command::Enter));
    assert_eq!(sent(&mut field), []);
    field.paste(mark, plain("X"), false);
    assert_eq!(sent(&mut field)[0].prompt, "a X b".into());
    assert_eq!(text(&field), "‸");
}

#[test]
fn whoever_goes_on_typing_didnt_want_to_send_yet() {
    let mut field = field("a‸");
    let mark = field.start_paste();
    field.run(Command::Enter);
    field.type_text("b");
    field.paste(mark, plain("X"), false);
    assert_eq!(sent(&mut field), []);
    assert_eq!(text(&field), "aXb‸");
}

#[test]
fn a_failed_paste_changes_nothing_and_sends_nothing() {
    let mut field = field("a«b»");
    let mark = field.start_paste();
    field.run(Command::Enter);
    field.paste(mark, None, false);
    assert_eq!(sent(&mut field), []);
    assert_eq!(text(&field), "a«b»");
    field.run(Command::Enter);
    assert_eq!(sent(&mut field).len(), 1);
}

#[test]
fn nothing_disturbs_an_input_method() {
    let mut field = field("a‸");
    field.type_text("b");
    field.run(Command::Enter);
    let id = sent(&mut field)[0].id;
    let mark = field.start_paste();
    field.compose("に", None);
    field.paste(mark, plain("X"), false);
    field.failed(id, "No connection.".into());
    assert_eq!(text(&field), "に‸");
    assert_eq!(field.document().composing(), Some(0..3));
    field.compose("にほ", None);
    field.type_text("日本");
    assert_eq!(text(&field), "ab\n\nX日本‸");
    assert_eq!(field.document().composing(), None);
}

#[test]
fn an_input_method_that_says_nothing_changes_nothing() {
    let mut field = field("a«b»c");
    field.type_text("");
    field.compose("", None);
    assert_eq!(text(&field), "a«b»c");
    assert_eq!(field.take_events(), []);
}

#[test]
fn a_command_keeps_the_preview_of_an_input_method() {
    let mut field = field("a‸");
    field.compose("に", None);
    field.run(go(To::Start));
    assert_eq!(text(&field), "‸aに");
    field.compose("ほ", None);
    field.press(9., 0., 1, false);
    assert_eq!(text(&field), "ほaに‸");
}

#[test]
fn an_obstacle_keeps_the_prompt_and_says_why() {
    let mut field = field("a‸");
    field.set_obstacle(Some("Not connected.".into()));
    assert!(field.run(Command::Enter));
    assert_eq!(field.take_events(), [Event::Refused]);
    assert_eq!(field.notice(), Some("Not connected."));
    field.set_obstacle(Some("Not trusted.".into()));
    assert_eq!(field.notice(), Some("Not trusted."));
    field.set_obstacle(None);
    assert_eq!(field.notice(), None);
    field.set_obstacle(Some("Not connected.".into()));
    assert_eq!(field.notice(), None, "the user hasn't tried it again");
    field.set_obstacle(None);
    field.run(Command::Enter);
    assert_eq!(sent(&mut field).len(), 1);
}

#[test]
fn a_waiting_prompt_can_be_changed_and_left_alone() {
    let mut field = field("my draft‸");
    field.change("7".into(), "waiting".into());
    assert_eq!(field.take_events(), [Event::Changed]);
    field.change("7".into(), "waiting".into());
    assert_eq!(field.take_events(), []);
    field.type_text("!");
    field.run(Command::Enter);
    let outgoing = sent(&mut field).remove(0);
    assert_eq!(outgoing.replaces, Some("7".into()));
    assert_eq!(outgoing.prompt, "waiting!".into());
    assert_eq!(text(&field), "my draft‸");

    field.change("8".into(), "other".into());
    field.change("9".into(), "third".into());
    assert_eq!(field.take_events()[0], Event::Kept("8".into()));
    assert!(field.run(Command::Escape));
    let expected = [Event::Kept("9".into()), Event::Changed];
    assert_eq!(field.take_events(), expected);
    assert_eq!(text(&field), "my draft‸");
}

/// As if some time had passed.
fn wait(field: &mut Field<Font>) {
    field.asked = None;
    if let Some(notice) = &mut field.notice {
        notice.stays_until = None;
    }
}

#[test]
fn a_prompt_that_the_agent_has_got_goes_on_as_a_new_one() {
    let mut field = field("my draft‸");
    field.set_waiting(vec!["7".into()]);
    assert_eq!(field.take_events(), []);
    field.change("7".into(), "waiting".into());
    field.take_events();
    field.set_waiting(vec![]);
    assert_eq!(text(&field), "my draft‸");
    assert_eq!(field.notice(), Some(IS_CLOSED));
    assert_eq!(field.take_events(), [Event::Changed]);
    assert!(!field.set_waiting(vec![]), "that's nothing new");
    assert_eq!(field.take_events(), []);

    field.change("7".into(), "waiting".into());
    // That's no reason to interrupt an input method.
    field.compose("ni", None);
    for keys in [vec![], vec!["7".into()], vec![]] {
        field.set_waiting(keys);
        assert_eq!(field.changing(), Some("7"));
    }
    field.type_text("に");
    assert_eq!(field.changing(), None);
    assert_eq!(text(&field), "waitingに‸");
    assert_eq!(field.notice(), Some(IS_NEW));
    field.run(Command::Enter);
    let outgoing = sent(&mut field).remove(0);
    assert_eq!(outgoing.replaces, None);
    assert_eq!(outgoing.prompt, "waitingに".into());
    assert_eq!(text(&field), "my draft‸");
}

#[test]
fn changes_from_before_a_restart_dont_get_out_of_reach() {
    let mut before = field("draft‸");
    before.change("7".into(), "seven".into());
    before.type_text("!");
    before.run(Command::Escape);
    let mut after = field("‸");
    after.set_waiting(vec!["8".into()]);
    after.restore(before.draft());
    assert_eq!(text(&after), "seven!\n\ndraft‸");
    assert_eq!(after.notice(), Some(IS_IN_DRAFT));
}

#[test]
fn a_waiting_prompt_stays_if_an_image_for_it_cant_be_read() {
    let picture = std::sync::Arc::new(Picture::loading(None));
    let mut field = field("‸");
    field.change("7".into(), "seven".into());
    field.insert_chips(vec![Chip::Image(picture.clone())]);
    field.run(Command::Enter);
    field.take_events();
    picture.arrived(None);
    field.picture_arrived(&picture);
    let expected = [Event::Kept("7".into()), Event::Changed];
    assert_eq!(field.take_events(), expected);
}

#[test]
fn enter_for_a_prompt_that_is_gone_doesnt_send_the_draft() {
    for (draft, typed) in [("half‸", ""), ("half‸", " b"), ("‸", " b")] {
        let mut field = field(draft);
        field.change("7".into(), "seven".into());
        field.set_waiting(vec![]);
        field.type_text(typed);
        field.run(Command::Enter);
        assert_eq!(sent(&mut field), []);
        assert_eq!(field.notice(), Some(NEWS), "{draft:?} {typed:?}");
    }
}

#[test]
fn nobody_is_asked_about_what_they_know() {
    let came_back = || {
        let mut field = field("half‸");
        field.change("7".into(), "seven".into());
        field.type_text("!");
        field
    };
    let is_sent = |field: &mut Field<Font>, expected: &str| {
        field.take_events();
        field.run(Command::Enter);
        assert_eq!(sent(field)[0].prompt, expected.into());
    };
    // Much later.
    let mut later = came_back();
    later.run(Command::Enter);
    later.came_up.as_mut().unwrap().1 -= DOUBT;
    is_sent(&mut later, "half");
    // The user has put them together.
    let mut together = came_back();
    together.set_waiting(vec![]);
    together.run(Command::Escape);
    is_sent(&mut together, "seven!\n\nhalf");
    // Somebody who moves the cursor sees where it is.
    let looks: [fn(&mut Field<Font>); 3] = [
        |field| _ = field.run(go(To::Up)),
        |field| _ = field.run(Command::SelectAll),
        |field| field.press(0., 0., 1, false),
    ];
    for look in looks {
        let mut field = field("a‸");
        field.run(Command::Enter);
        let id = sent(&mut field)[0].id;
        field.type_text("b");
        field.failed(id, "No connection.".into());
        look(&mut field);
        is_sent(&mut field, "a\n\nb");
    }
    // An earlier prompt is something else.
    let mut earlier = field("‸");
    earlier.set_earlier(vec!["again".into()]);
    earlier.change("7".into(), "seven".into());
    earlier.set_waiting(vec![]);
    earlier.run(go(To::Up));
    is_sent(&mut earlier, "again");
}

#[test]
fn a_text_that_has_just_come_up_isnt_sent_by_the_same_key() {
    let mut field = field("half‸");
    field.come_up();
    field.run(Command::Enter);
    assert_eq!((sent(&mut field), field.notice()), (vec![], Some(CAME_UP)));
}

#[test]
fn a_prompt_that_comes_back_isnt_replaced_by_the_next_letter() {
    let mut field = field("«first»");
    field.run(Command::Enter);
    let id = sent(&mut field)[0].id;
    field.failed(id, "No connection.".into());
    field.type_text("n");
    assert_eq!(text(&field), "firstn‸");
}

/// Moves the prompt from the user's device to another one.
fn move_away(field: &mut Field<Font>) {
    let here = Device::new();
    field.move_to(here, here.next(true));
}

#[test]
fn a_prompt_can_move_to_another_device() {
    let mut late = field("‸");
    late.insert_chips(vec![Chip::file("a/b")]);
    let mut field = field("a «b» c");
    move_away(&mut field);
    assert_eq!(text(&field), "a «b» c");
    // It belongs to that device now, so the app has to save it there.
    assert_eq!(field.take_events(), [Event::Changed]);

    // What was waiting for an input method comes along.
    field.compose("ni", None);
    field.restore(late.draft());
    move_away(&mut field);
    assert!(has_marked_file(&field));
}

/// Whether the prompt starts with a file, and that's known to be on the user's device.
fn has_marked_file(field: &Field<Font>) -> bool {
    let draft = field.draft();
    let first = draft.prompt().parts.first();
    matches!(first, Some(Part::File(file)) if file.is_here)
}

/// The user chooses another device because this one can't do it.
#[test]
fn a_refused_prompt_can_move_to_another_device() {
    let mut field = field("‸");
    field.insert_chips(vec![Chip::file("a/b")]);
    field.run(Command::Enter);
    let id = sent(&mut field)[0].id;
    field.failed(id, "There's no such folder.".into());
    assert!(!has_marked_file(&field));
    move_away(&mut field);
    assert!(has_marked_file(&field));

    field.run(Command::SelectAll);
    field.run(Command::DeleteBack);
    field.run(go(To::Up));
    assert!(has_marked_file(&field), "it's also an earlier prompt");
    field.run(Command::SelectAll);
    field.run(Command::DeleteBack);
    let undone = [(); 3].map(|()| {
        field.run(Command::Undo);
        has_marked_file(&field)
    });
    assert_eq!(undone, [true, false, true], "it was empty in between");
}

#[test]
fn what_was_sent_for_the_old_device_doesnt_go_to_the_new_one() {
    for moves in [false, true] {
        let mut field = field("a‸");
        let mark = field.start_paste();
        field.run(Command::Enter);
        if moves {
            move_away(&mut field);
        }
        field.paste(mark, plain("X"), false);
        assert_eq!(sent(&mut field).is_empty(), moves);
    }
}

#[test]
fn an_open_list_is_asked_for_again_on_another_device() {
    // Here, the user isn't looking for anything.
    let mut quiet = field("@a‸");
    move_away(&mut quiet);
    assert_eq!(quiet.take_events(), [Event::Changed]);

    let mut field = field("‸");
    field.type_text("@a");
    let old = query(&mut field);
    field.answer(old.id, vec![file("a/b")], true);
    move_away(&mut field);
    let new = query(&mut field);
    assert_eq!((new.text.as_str(), new.id == old.id), ("a", false));
    field.answer(old.id, vec![file("a/b")], true);
    let list = field.suggestions().list().unwrap();
    assert!(list.items().is_empty() && list.is_waiting());
}

#[test]
fn a_draft_that_comes_back_only_goes_out_if_the_user_means_it() {
    let change = || {
        let mut field = field("half a thought‸");
        field.change("7".into(), "waiting".into());
        field.type_text("!");
        field.run(Command::Enter);
        assert_eq!(sent(&mut field).len(), 1);
        field
    };
    let mut twice = change();
    twice.run(Command::Enter);
    twice.send();
    assert_eq!(sent(&mut twice), []);
    assert_eq!(twice.notice(), Some(CAME_UP));
    wait(&mut twice);
    twice.run(Command::Enter);
    assert_eq!(sent(&mut twice)[0].prompt, "half a thought".into());
    // Whoever goes on with it knows what's there.
    let mut again = change();
    again.type_text("s");
    again.run(Command::Enter);
    assert_eq!(sent(&mut again)[0].prompt, "half a thoughts".into());
}

#[test]
fn what_has_joined_the_text_by_itself_isnt_sent_without_a_question() {
    let mut field = field("first‸");
    field.run(Command::Enter);
    let first = sent(&mut field)[0].id;
    field.type_text("secon");
    field.failed(first, "No connection.".into());
    // Nobody reads that fast.
    field.type_text("d");
    assert_eq!(field.notice(), Some("No connection."));
    wait(&mut field);
    field.type_text("!");
    assert_eq!(field.notice(), None);
    assert_eq!(text(&field), "first\n\nsecond!‸");

    field.set_obstacle(Some("Not connected.".into()));
    field.run(Command::Enter);
    field.set_obstacle(None);
    for _ in 0..2 {
        field.run(Command::Enter);
        assert_eq!(sent(&mut field), []);
        assert_eq!(field.notice(), Some(NEWS));
    }
    wait(&mut field);
    field.run(Command::Enter);
    let both = sent(&mut field)[0].id;
    // In an empty editor, it's clear what's sent.
    field.failed(both, "No connection.".into());
    field.run(Command::Enter);
    let again = sent(&mut field).remove(0);
    assert_eq!(again.prompt, "first\n\nsecond!".into());
    field.type_text("third");
    field.run(Command::Enter);
    let third = sent(&mut field)[0].id;
    for id in [again.id, third] {
        field.failed(id, "No connection.".into());
    }
    field.run(Command::Enter);
    let again = sent(&mut field).remove(0);
    assert_eq!(again.prompt, "first\n\nsecond!\n\nthird".into());

    // Whoever has emptied the text knows what's in it.
    field.type_text("x");
    field.failed(again.id, "No connection.".into());
    field.run(Command::SelectAll);
    field.run(Command::DeleteBack);
    field.type_text("y");
    field.run(Command::Enter);
    assert_eq!(sent(&mut field)[0].prompt, "y".into());

    let picture = std::sync::Arc::new(Picture::loading(None));
    field.insert_chips(vec![Chip::Image(picture.clone())]);
    field.type_text("see above");
    picture.arrived(None);
    field.picture_arrived(&picture);
    field.run(Command::Enter);
    assert_eq!((sent(&mut field), field.notice()), (vec![], Some(NEWS)));
}

#[test]
fn a_key_that_is_held_does_one_thing() {
    let list = || {
        let mut field = field("‸");
        field.type_text("@a");
        let query = query(&mut field);
        field.answer(query.id, vec![file("a/b")], true);
        field
    };
    let mut chosen = list();
    chosen.run(Command::Enter);
    let after = text(&chosen);
    assert!(chosen.repeat(Command::Enter));
    assert_eq!((text(&chosen), sent(&mut chosen)), (after, vec![]));

    let mut waiting = list();
    waiting.change("7".into(), "waiting @a".into());
    waiting.type_text("b");
    waiting.run(Command::Escape);
    assert!(waiting.repeat(Command::Escape));
    assert_eq!(waiting.changing(), Some("7"));

    let mut code = field("```\na‸");
    code.run(Command::Enter);
    code.repeat(Command::Enter);
    code.repeat(Command::DeleteBack);
    assert_eq!(text(&code), "```\na\n‸");
    code.change("7".into(), "seven".into());
    code.type_text("!");
    code.run(Command::Enter);
    code.repeat(Command::Enter);
    assert_eq!(text(&code), "```\na\n‸", "it was for the other text");
}

#[test]
fn the_user_learns_that_changes_werent_sent() {
    let mut field = field("‸");
    field.change("7".into(), "seven".into());
    field.change("8".into(), "eight".into());
    assert_eq!(field.notice(), None);
    field.type_text("!");
    field.change("7".into(), "seven".into());
    assert_eq!(field.notice(), Some(LEFT));
    field.type_text("!");
    field.run(Command::Escape);
    assert_eq!(field.notice(), None);
    field.change("7".into(), "other".into());
    assert_eq!(field.notice(), Some(OUTDATED));
    field.run(Command::Escape);
    assert_eq!(text(&field), "seven!‸");
    field.set_waiting(vec![]);
    assert_eq!(field.notice(), Some(IS_IN_DRAFT));
    assert_eq!(text(&field), "eight!\n\nseven!‸");
}
#[test]
fn a_paste_for_another_text_holds_up_nothing() {
    let mut field = field("a‸");
    let mark = field.start_paste();
    field.change("7".into(), "waiting".into());
    field.take_events();
    field.paste(mark, plain("X"), false);
    assert_eq!(field.take_events(), [Event::Changed]);
    field.stop_changing();
    assert_eq!(text(&field), "aX‸");
    field.run(Command::Enter);
    assert_eq!(sent(&mut field)[0].prompt, "aX".into());
}

#[test]
fn only_what_the_user_has_seen_is_sent() {
    let mut old = field("old‸");
    let mut field = field("‸");
    let mark = field.start_paste();
    field.run(Command::Enter);
    field.restore(old.draft());
    field.paste(mark, plain("X"), false);
    assert_eq!(sent(&mut field), []);
    assert_eq!(field.notice(), Some(NEWS));
    assert_eq!(text(&field), "old\n\nX‸");
    old.run(Command::Enter);
}

#[test]
fn a_click_never_sends() {
    let mut field = field("a‸");
    let mark = field.start_paste();
    field.run(Command::Enter);
    field.set_obstacle(Some("Not connected.".into()));
    field.paste(mark, plain("X"), false);
    assert_eq!(field.notice(), Some("Not connected."));
    field.set_obstacle(None);
    field.press(0., 0., 1, false);
    assert_eq!(sent(&mut field), []);
}

#[test]
fn the_app_learns_about_every_change_once() {
    let mut field = field("a‸");
    field.type_text("b");
    assert_eq!(field.take_events(), [Event::Changed]);
    field.run(go(To::Left));
    assert_eq!(field.take_events(), []);
    field.run(Command::Enter);
    let events = field.take_events();
    assert!(matches!(&events[..], [Event::Send(_), Event::Changed]));
    let Event::Send(Outgoing { id, .. }) = events[0] else {
        unreachable!();
    };
    assert!(!field.draft().is_empty());
    field.arrived(id);
    assert_eq!(field.take_events(), [Event::Changed]);
    assert!(field.draft().is_empty());
}

#[test]
fn a_draft_can_come_back_while_the_user_is_typing() {
    let draft = field("old‸").draft();
    let mut field = field("n‸");
    field.compose("ew", None);
    field.restore(draft);
    assert_eq!(text(&field), "new‸");
    assert_eq!(field.draft().prompt().plain_text(), "old\n\nnew");
    field.type_text("ew");
    assert_eq!(text(&field), "old\n\nnew‸");
}

#[test]
fn what_was_on_its_way_comes_again_with_the_draft() {
    let mut before = field("a‸");
    before.run(Command::Enter);
    let sent = sent(&mut before);
    before.type_text("b");

    let mut after = field("‸");
    after.restore(before.draft());
    let expected = [Event::Send(sent[0].clone()), Event::Changed];
    assert_eq!(after.take_events(), expected);
    assert_eq!(text(&after), "b‸");
    after.failed(sent[0].id, "No connection.".into());
    assert_eq!(text(&after), "a\n\nb‸");
}

#[test]
fn an_image_can_be_sent_before_it_was_read() {
    let picture = std::sync::Arc::new(Picture::loading(None));
    let mut field = field("a‸");
    field.insert_chips(vec![Chip::Image(picture.clone())]);
    field.run(Command::Enter);
    assert_eq!(sent(&mut field), []);
    assert!(field.is_leaving());
    // An input method can show its preview for as long as the user thinks.
    field.compose("に", None);
    picture.arrived(Some(image()));
    assert!(field.picture_arrived(&picture));
    let expected = vec![Part::Text("a ".into()), Part::Image(image())];
    assert_eq!(sent(&mut field)[0].prompt.parts, expected);
    assert!(!field.is_leaving());
    assert!(!field.picture_arrived(&Picture::loading(None)));
}

#[test]
fn a_prompt_isnt_sent_without_its_image() {
    let picture = std::sync::Arc::new(Picture::loading(None));
    let mut field = field("a‸");
    field.insert_chips(vec![Chip::Image(picture.clone())]);
    field.run(Command::Enter);
    picture.arrived(None);
    field.picture_arrived(&picture);
    assert_eq!(sent(&mut field), []);
    assert_eq!(text(&field), "a  ‸");
    assert_eq!(field.notice(), Some(UNREADABLE));
    // It isn't what the user has sent.
    field.run(Command::Enter);
    assert_eq!((sent(&mut field), field.notice()), (vec![], Some(NEWS)));
    wait(&mut field);

    // Undo brings its chip back, and that one can't be sent either.
    field.run(Command::Undo);
    field.run(go(To::End));
    assert!(text(&field).contains('\u{fffc}'));
    field.run(Command::Enter);
    assert_eq!(sent(&mut field), []);
    for _ in 0..2 {
        assert_eq!(field.notice(), Some(UNREADABLE));
        field.run(Command::Enter);
        assert_eq!(sent(&mut field), []);
    }
    wait(&mut field);
    field.run(Command::Enter);
    assert_eq!(sent(&mut field)[0].prompt, "a".into());

    let picture = std::sync::Arc::new(Picture::loading(None));
    field.type_text("b");
    field.insert_chips(vec![Chip::Image(picture.clone())]);
    field.run(Command::Enter);
    // Something else was there for a moment.
    field.type_text("c");
    field.run(Command::DeleteBack);
    picture.arrived(None);
    field.picture_arrived(&picture);
    field.run(Command::Enter);
    assert_eq!((sent(&mut field), field.notice()), (vec![], Some(NEWS)));
}

#[test]
fn chips_keep_a_distance_from_words() {
    for (before, after) in [
        ("‸", "* ‸"),
        ("see‸", "see * ‸"),
        ("see ‸", "see * ‸"),
        ("(‸)", "(*‸)"),
        ("see‸.", "see *‸."),
        ("a‸b", "a * ‸b"),
        ("a‸ b", "a *‸ b"),
        ("«x» b", "*‸ b"),
    ] {
        let mut field = field(before);
        field.insert_chips(vec![image_chip()]);
        assert_eq!(text(&field).replace('\u{fffc}', "*"), after, "{before:?}");
    }
    let mut field = field("a‸");
    let mark = field.start_paste();
    field.paste_chips(mark, vec![image_chip(), Chip::file("b")]);
    assert_eq!(text(&field), "a \u{fffc} \u{fffc} ‸");
}

/// Whatever happens in whatever order: nothing panics, the cursor is in the view after a key, the
/// rows are the same as if they were made anew, and nothing gets lost if the app ends.
#[test]
fn everything_works_in_any_order() {
    let commands = [
        Command::Enter,
        Command::ShiftEnter,
        Command::Tab,
        Command::ShiftTab,
        Command::Escape,
        Command::DeleteBack,
        Command::DeleteForward,
        Command::DeleteWordBack,
        Command::DeleteWordForward,
        Command::Undo,
        Command::Undo,
        Command::Redo,
        Command::SelectAll,
        Command::Toggle(Style::STRONG),
        Command::Toggle(Style::CODE),
    ];
    let places = [
        To::Left,
        To::Right,
        To::WordLeft,
        To::WordRight,
        To::Up,
        To::Down,
        To::PageUp,
        To::PageDown,
        To::RowStart,
        To::RowEnd,
        To::ParagraphUp,
        To::ParagraphDown,
        To::Start,
        To::End,
    ];
    let mut random = Random::new(21);
    for _ in 0..rounds(150) {
        let mut field = field(&random.text(20));
        field.set_earlier(vec!["earlier".into(), "one\ntwo".into()]);
        let mut size = (10., 4.);
        let mut marks = Vec::new();
        let mut unread = Vec::new();
        let mut open = Vec::new();
        for _ in 0..60 {
            let point = |random: &mut Random| {
                let part = |random: &mut Random, end: usize| random.below(end) as f32 / 10. - 2.;
                (part(random, 150), part(random, 90))
            };
            let mut is_key = false;
            match random.below(24) {
                0..=4 => {
                    let text = random.text(3);
                    field.type_text(&text);
                    is_key = !text.is_empty();
                }
                5..=8 => {
                    let to = random.one_of(&places);
                    is_key = field.run(random.one_of(&[Command::Move(to), Command::Select(to)]));
                }
                9..=11 => is_key = field.run(random.one_of(&commands)),
                12 => field.compose(&random.text(2), None),
                13 => {
                    let (x, y) = point(&mut random);
                    field.press(x, y, 1 + random.below(3), random.below(4) == 0);
                }
                14 => {
                    let (x, y) = point(&mut random);
                    field.drag(x, y);
                }
                15 => field.scroll(random.below(100) as f32 / 10. - 5.),
                16 => marks.push(field.start_paste()),
                17 if !marks.is_empty() => {
                    let mark = marks.swap_remove(random.below(marks.len()));
                    let pasted = plain(&random.text(6)).filter(|_| random.below(4) > 0);
                    field.paste(mark, pasted, random.below(2) == 0);
                }
                18 => {
                    let picture = std::sync::Arc::new(Picture::loading(None));
                    unread.push(picture.clone());
                    field.insert_chips(vec![Chip::Image(picture), Chip::file("a/b")]);
                }
                19 => {
                    if let Some(picture) = unread.pop() {
                        picture.arrived((random.below(2) == 0).then(image));
                        field.picture_arrived(&picture);
                    }
                }
                20 => {
                    field.type_text(random.one_of(&["@", "/", " @a"]));
                    let suggestions = vec![file("a/b"), command("/x")];
                    if let Some(id) = open.pop() {
                        field.answer(id, suggestions, random.below(2) == 0);
                    }
                }
                21 => match random.below(4) {
                    0 => field.stop_changing(),
                    1 => {
                        let keys = ["1", "2"].map(str::to_owned).into_iter();
                        field.set_waiting(keys.filter(|_| random.below(2) == 0).collect());
                    }
                    _ => field.change(random.one_of(&["1", "2"]).into(), "waiting".into()),
                },
                22 => field.restore(field.draft()),
                _ => {
                    size = (
                        1. + random.below(200) as f32 / 10.,
                        1. + random.below(5) as f32,
                    )
                }
            }
            for event in field.take_events() {
                match event {
                    Event::Query(query) => open.push(query.id),
                    Event::Send(outgoing) => match random.below(3) {
                        0 => field.arrived(outgoing.id),
                        1 => field.failed(outgoing.id, "Failed.".into()),
                        _ => {}
                    },
                    _ => {}
                }
            }
            let shown = field.show(size.0, size.1);
            if is_key {
                let (_, y) = field.locate_cursor();
                assert!(y > -0.001 && y <= size.1 - 0.999, "{y} of {size:?}");
            }
            let mut fresh = Field::new(Font::default());
            let content = field.document().content();
            *fresh.desk.document_mut() = Document::new(&content, field.document().selection());
            let rows: Vec<_> = shown
                .iter()
                .map(|shown| (shown.line, shown.index))
                .collect();
            fresh.show(size.0, size.1);
            fresh.scroll_to(0.);
            let all = fresh.show(size.0, 1e9);
            let start = all.iter().position(|all| (all.line, all.index) == rows[0]);
            let same = &all[start.expect("the row exists")..];
            for (shown, same) in shown.iter().zip(same) {
                assert_eq!((shown.line, shown.index), (same.line, same.index));
                assert_eq!(shown.row.range, same.row.range);
            }
        }

        check_restart(&field.draft());

        // Once everything has arrived, nothing holds up the next prompt.
        for mark in marks {
            field.paste(mark, plain("x"), false);
        }
        for picture in unread {
            picture.arrived(Some(image()));
            field.picture_arrived(&picture);
        }
        field.type_text("!");
        field.take_events();
        for _ in 0..3 {
            // First there may be a question, and then an image may be missing that undo has brought
            // back.
            wait(&mut field);
            field.run(Command::Send);
        }
        assert!(!sent(&mut field).is_empty() && !field.is_leaving());
    }
}

/// Nothing gets lost if the app ends now and starts again.
#[track_caller]
fn check_restart(draft: &Draft) {
    let waiting = draft.waiting.iter().chain(&draft.left);
    let waiting = waiting.map(|waiting| &waiting.prompt);
    let mut prompts = waiting.chain(&draft.unfinished).chain([&draft.prompt]);
    if prompts.any(|prompt| Fragment::from_prompt(prompt).to_prompt() != *prompt) {
        // Characters that were typed one by one can be too many together.
        return;
    }
    let saved = serde_json::to_string(draft).unwrap();
    let mut restored = Field::new(Font::default());
    restored.restore(serde_json::from_str(&saved).unwrap());
    assert_eq!(sent(&mut restored), draft.sent);
    let mut again = restored.draft();
    if !draft.unfinished.is_empty() {
        let text = again.prompt.plain_text();
        for prompt in draft.unfinished.iter().chain([&draft.prompt]) {
            let part = prompt.plain_text();
            assert!(text.contains(&part), "{part:?} in {text:?}");
        }
        (again.prompt, again.selection) = (draft.prompt.clone(), draft.selection);
        again.unfinished = draft.unfinished.clone();
    }
    assert_eq!(again, *draft);
}
