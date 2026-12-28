use super::*;
use crate::testing::{Random, document, marked, rounds};

#[track_caller]
fn check(before: &str, command: impl FnOnce(&mut Document), after: &str) {
    let mut document = document(before);
    let before = marked(&document);
    let revision = document.revision();
    command(&mut document);
    assert_eq!(marked(&document), after);
    if document.revision() != revision {
        assert!(document.undo());
        assert_eq!(marked(&document), before, "after undo");
        assert!(!document.undo(), "undo took two steps");
        assert!(document.redo());
        assert_eq!(marked(&document), after, "after redo");
    }
}

#[test]
fn lists_and_quotes_continue() {
    for (before, after) in [
        ("a‸b", "a\n‸b"),
        ("«ab»c", "\n‸c"),
        ("- a‸", "- a\n- ‸"),
        ("- a‸ b", "- a\n- ‸b"),
        ("- [x] a‸", "- [x] a\n- [ ] ‸"),
        ("> a‸", "> a\n> ‸"),
        ("> 1. a‸", "> 1. a\n> 2. ‸"),
        ("  * a‸", "  * a\n  * ‸"),
        // Before the text of the item, it's just a new line.
        ("‸- a", "\n‸- a"),
        ("-‸ a", "-\n‸ a"),
        // An empty item ends the list.
        ("- a\n- ‸", "- a\n‸"),
        ("1. a\n2. ‸", "1. a\n‸"),
        ("- a\n  - b\n  - ‸", "- a\n  - b\n- ‸"),
        ("3. a\n   - ‸", "3. a\n4. ‸"),
        ("- [ ] a\n- [ ] ‸", "- [ ] a\n‸"),
        ("> - ‸", "> ‸"),
        ("> ‸", "‸"),
        ("> > ‸", "> ‸"),
        ("a\n---‸", "a\n---\n‸"),
    ] {
        check(before, Document::new_line, after);
    }
}

#[test]
fn numbers_below_a_new_item_go_up() {
    check(
        "1. a‸\n2. b\n   more\n\n3. c\n5. d",
        Document::new_line,
        "1. a\n2. ‸\n3. b\n   more\n\n4. c\n5. d",
    );
    // Someone who numbers everything with 1 wants to keep it like that.
    check("1. a‸\n1. b", Document::new_line, "1. a\n2. ‸\n1. b");
    check(
        "08. a‸\n09. b\n10. c\n12. d",
        Document::new_line,
        "08. a\n09. ‸\n10. b\n11. c\n12. d",
    );
    // Also if it belonged to the item above until now.
    check(
        "1. a\n   - ‸\n2. b\n3. c",
        Document::new_line,
        "1. a\n2. ‸\n3. b\n4. c",
    );
}

#[test]
fn code_blocks_keep_their_indentation() {
    for (before, after) in [
        ("```\n  a‸\n```", "```\n  a\n  ‸\n```"),
        ("```\n  ‸  a\n```", "```\n  \n  ‸  a\n```"),
        ("```\n- a‸\n```", "```\n- a\n‸\n```"),
        // The end comes by itself, but only if there isn't one.
        ("```rust‸", "```rust\n‸\n```"),
        ("~~~~‸\nbelow", "~~~~\n‸\n~~~~\nbelow"),
        ("```‸\na\n```", "```\n‸\na\n```"),
        ("- ```‸", "- ```\n  ‸\n  ```"),
    ] {
        check(before, Document::new_line, after);
    }
}

#[test]
fn a_marker_goes_with_one_backspace() {
    for (before, after) in [
        ("- a\n- ‸", "- a\n‸"),
        ("- [ ] ‸", "‸"),
        ("  12. ‸", "  ‸"),
        ("> ‸", "‸"),
        ("- a‸", "- ‸"),
        ("a - ‸", "a -‸"),
        ("    ‸", "   ‸"),
        ("«ab»c", "‸c"),
        ("‸a", "‸a"),
    ] {
        check(before, Document::delete_back, after);
    }
}

#[test]
fn deleting_by_character_and_word() {
    check("a‸👨‍👩‍👧b", Document::delete_forward, "a‸b");
    check("ab‸", Document::delete_forward, "ab‸");
    check("»ab«c", Document::delete_forward, "‸c");
    check(
        "fix the bug ‸now",
        Document::delete_word_back,
        "fix the ‸now",
    );
    check("fix ‸the bug", Document::delete_word_forward, "fix ‸bug");
    check("a\n‸b", Document::delete_word_back, "a‸b");
}

#[test]
fn list_items_move_below_the_one_above() {
    for (before, after) in [
        ("- a\n- b‸", "- a\n  - b‸"),
        ("10. a\n11. ‸", "10. a\n    11. ‸"),
        ("- a\n  - b\n- c‸", "- a\n  - b\n  - c‸"),
        ("- a\n  - b\n  - c‸", "- a\n  - b\n    - c‸"),
        ("- [ ] a\n- [ ] b‸", "- [ ] a\n  - [ ] b‸"),
        ("> - a\n> - b‸", "> - a\n>   - b‸"),
        ("```\n‸a\n```", "```\n    ‸a\n```"),
        ("```\n«a\n\nb»\n```", "```\n    «a\n\n    b»\n```"),
    ] {
        assert!(document(before).can_indent());
        check(before, Document::indent, after);
    }
    assert!(!document("a‸").can_indent());
    for (before, after) in [
        ("- a\n  - b‸", "- a\n- b‸"),
        ("10. a\n    - ‸", "10. a\n- ‸"),
        ("- a\n  - b\n    - c‸", "- a\n  - b\n  - c‸"),
        ("> - a\n>   - b‸", "> - a\n> - b‸"),
        ("  - ‸", "- ‸"),
        ("- a‸", "- a‸"),
        ("```\n      a‸\n```", "```\n  a‸\n```"),
    ] {
        check(before, Document::outdent, after);
    }
}

#[test]
fn bold_text_can_be_switched_on_and_off() {
    let bold = |document: &mut Document| document.toggle(Style::STRONG);
    for (before, after) in [
        // Switch it on, type, and switch it off.
        ("a ‸", "a **‸**"),
        ("a **‸**", "a ‸"),
        ("a **b‸**", "a **b**‸"),
        // The word around the cursor.
        ("some‸thing", "**some‸thing**"),
        ("**some‸thing**", "some‸thing"),
        ("**‸a**", "‸a"),
        // A selection.
        ("a «b» c", "a **«b»** c"),
        ("a **«b»** c", "a «b» c"),
        ("a »**b**« c", "a »b« c"),
        ("a« b »c", "a **«b»** c"),
        ("**«a» b**", "«a» **b**"),
        ("**a »b« c**", "**a** »b« **c**"),
        ("«a **b** c»", "**«a b c»**"),
        ("«a\n\n- b»", "**«a**\n\n- **b»**"),
        ("**«a**\n\n- **b»**", "«a\n\n- b»"),
        ("*«a»*", "***«a»***"),
        ("« »", "« »"),
        // In code, these would only be signs.
        ("«a\n```\nb\n```»", "**«a»**\n```\nb\n```"),
        ("```\n«b»\n```", "```\n«b»\n```"),
        ("```\nb ‸\n```", "```\nb ‸\n```"),
        // It would be no heading any more.
        ("«# a»", "# **«a»**"),
        ("# **«a»**", "# «a»"),
        // What's in a list has its own rules for spaces.
        (
            "«- a\n  - b\n    - c\n\t- d»",
            "- **«a**\n  - **b**\n    - **c**\n\t- **d»**",
        ),
        (
            "- **«a**\n  - **b**\n    - **c**\n\t- **d»**",
            "- «a\n  - b\n    - c\n\t- d»",
        ),
    ] {
        check(before, bold, after);
    }
}

#[test]
fn what_changes_nothing_isnt_a_step() {
    let mut document = document("«a\nb»");
    document.type_text("c");
    document.undo();
    document.outdent();
    assert!(document.redo(), "nothing has changed since");
    assert_eq!(marked(&document), "c‸");
}

/// Otherwise the window would freeze for seconds with a few thousand lines.
#[test]
fn many_lines_are_one_change() {
    type Command = fn(&mut Document);
    let bold: Command = |document| document.toggle(Style::STRONG);
    let new_item: Command = |document| {
        document.move_to(4);
        document.new_line();
    };
    let lines = |line: &dyn Fn(usize) -> String| (1..=50).map(line).collect::<String>();
    let text = lines(&|number| format!("line {number}\n"));
    let code = lines(&|number| format!("    line {number}\n"));
    let list = lines(&|number| format!("{number}. a\n"));
    for (text, command) in [
        (&text, Document::indent as Command),
        (&code, Document::outdent),
        (&text, bold),
        (&list, new_item),
    ] {
        let mut document = document(text);
        document.select_all();
        document.take_damage();
        command(&mut document);
        assert_ne!(document.text().as_str(), text);
        assert!(document.take_damage().len() <= 2, "{text}");
        assert!(document.undo());
        assert_eq!(document.text().as_str(), text);
    }
}

#[test]
fn italic_and_bold_dont_get_mixed_up() {
    let italic = |document: &mut Document| document.toggle(Style::EMPHASIS);
    for (before, after) in [
        ("**«a»**", "***«a»***"),
        ("***«a»***", "**«a»**"),
        ("**‸**", "***‸***"),
        ("***‸***", "**‸**"),
        ("«**a**»", "*«**a**»*"),
    ] {
        check(before, italic, after);
    }
    let code = |document: &mut Document| document.toggle(Style::CODE);
    for (before, after) in [
        ("«a» b", "`«a»` b"),
        ("``a‸``", "``a``‸"),
        ("x\n«a\nb»\ny", "x\n```\n«a\nb»\n```\ny"),
        ("«```\na\n```»", "````\n«```\na\n```»\n````"),
        // These would tear a code block apart.
        ("```\n«a\nb»\n```", "```\n«a\nb»\n```"),
        ("«x\n```»\na\n```", "«x\n```»\na\n```"),
        ("```\na\n«b\n```\nx»", "```\na\n«b\n```\nx»"),
    ] {
        check(before, code, after);
    }
}

#[test]
fn undo_takes_back_words() {
    let mut document = Document::default();
    for text in ["f", "i", "x", " ", "i", "t", ".", "\n", "O", "k"] {
        document.type_text(text);
    }
    let mut states = vec![marked(&document)];
    while document.undo() {
        states.push(marked(&document));
    }
    assert_eq!(states, ["fix it.\nOk‸", "fix it.\n‸", "fix ‸", "‸"]);
    while document.redo() {}
    assert_eq!(marked(&document), "fix it.\nOk‸");
}

#[test]
fn undo_takes_back_what_an_input_method_gave_at_once() {
    let states = |words: &[&str]| {
        let mut document = Document::default();
        for word in words {
            document.compose(word, None);
            document.commit(word);
        }
        let mut states = Vec::new();
        while document.undo() {
            states.push(marked(&document));
        }
        states
    };
    assert_eq!(
        states(&["今日は", "天気が", "いい"]),
        ["今日は天気が‸", "今日は‸", "‸"]
    );
    // In Korean, it gives one syllable at a time, but there are spaces between the words.
    assert_eq!(states(&["한", "국", "어"]), ["‸"]);
    assert_eq!(states(&["caf", "é"]), ["‸"]);
}

#[test]
fn undo_takes_back_deletions_in_one_go() {
    let mut document = document("one two‸ three");
    for _ in 0..5 {
        document.delete_back();
    }
    document.delete_forward();
    assert_eq!(marked(&document), "on‸three");
    document.type_text("e");
    assert!(document.undo());
    assert_eq!(marked(&document), "on‸three");
    assert!(document.undo());
    assert_eq!(marked(&document), "one two‸ three");
}

#[test]
fn moving_the_cursor_starts_a_new_step() {
    let mut document = document("‸");
    document.type_text("a");
    document.move_to(0);
    document.move_to(1);
    document.type_text("b");
    assert!(document.undo());
    assert_eq!(marked(&document), "a‸");
}

#[test]
fn typing_over_a_selection_is_one_step() {
    let mut document = document("a «long» text");
    document.type_text("s");
    document.type_text("hort");
    assert_eq!(marked(&document), "a short‸ text");
    assert!(document.undo());
    assert_eq!(marked(&document), "a «long» text");
}

#[test]
fn undo_brings_back_what_was_sent() {
    let mut document = document("a ‸b");
    document.type_text("\u{fffc}");
    document.insert(Fragment::from_chip(Chip::file("src/main.rs")));
    document.send(PromptId::new());
    assert!(document.is_empty());
    assert!(document.undo());
    assert_eq!(document.content().to_plain_text(), "a src/main.rsb");
    assert!(document.chip_at(2).is_some());
}

#[test]
fn for_undo_a_send_that_fails_never_happened() {
    let id = PromptId::new();
    let sent = || {
        let mut document = document("‸");
        document.type_text("one ");
        document.type_text("two");
        document.select_all();
        document.send(id);
        document
    };
    let mut at_once = sent();
    assert!(at_once.take_back(id));
    check_consistency(&at_once);
    assert_eq!(marked(&at_once), "one two‸", "nothing is selected");
    assert!(!at_once.redo());
    assert!(at_once.undo());
    assert_eq!(marked(&at_once), "one ‸");

    let mut undone = sent();
    undone.undo();
    undone.undo();
    assert!(undone.take_back(id), "the user has already done it");
    assert_eq!(marked(&undone), "one ‸");
    assert!(undone.redo());
    assert_eq!(marked(&undone), "one two‸");
    assert!(!undone.redo());

    // What was typed after it can still be done again.
    let mut undone = sent();
    undone.type_text("new");
    undone.undo();
    undone.undo();
    assert!(undone.take_back(id));
    assert_eq!(marked(&undone), "«one two»");
    undone.redo();
    undone.redo();
    assert_eq!(marked(&undone), "new‸");
    // Here, the user only sees the prompt before it.
    let mut undone = sent();
    undone.type_text("second");
    let second = PromptId::new();
    undone.send(second);
    for _ in 0..3 {
        undone.undo();
    }
    assert!(undone.take_back(id));
    assert!(!undone.take_back(second));
    check_consistency(&undone);

    for (is_undone, expected) in [(false, "x\n\nnew‸"), (true, "x\n\n‸")] {
        let mut later = sent();
        later.type_text("new");
        if is_undone {
            later.undo();
        }
        assert!(!later.take_back(id));
        check_consistency(&later);
        later.put_on_top(0, Fragment::from_text("x"));
        assert_eq!(marked(&later), expected);
        assert_eq!(later.undo(), !is_undone);
        assert_eq!(marked(&later), "x\n\n‸");
        assert!(!later.undo());
        assert!(later.redo());
        assert_eq!(marked(&later), "x\n\nnew‸");
    }
}

#[test]
fn news_get_old() {
    for (is_empty, is_late, is_news) in [
        (true, false, true),
        (true, true, false),
        // The user may have been somewhere else in the meantime.
        (false, true, true),
    ] {
        let mut document = document(if is_empty { "‸" } else { "a‸" });
        document.note_news();
        if is_late {
            document.news.as_mut().unwrap().since -= 2 * READING;
        }
        document.type_text("b");
        document.type_text("c");
        assert_eq!(document.take_news(), is_news, "{is_empty} {is_late}");
        assert!(!document.take_news());
    }
}

#[test]
fn a_letter_before_a_loose_accent_becomes_one_character_with_it() {
    let type_e = |document: &mut Document| document.type_text("e");
    check("a\n‸\u{301}b", type_e, "a\ne\u{301}‸b");
}

#[test]
fn something_can_be_put_above_the_rest() {
    for (before, new, after) in [
        ("a‸b", "x", "x\n\na‸b"),
        ("‸", "x", "x‸"),
        ("a«b»", "x\n", "x\n\na«b»"),
    ] {
        let mut document = document(before);
        document.put_on_top(0, Fragment::from_text(new));
        assert_eq!(marked(&document), after);
    }
}
#[test]
fn paragraphs_can_be_put_one_below_the_other() {
    for (before, after) in [("‸", "x\n\ny‸"), ("a‸b", "x\n\ny\n\na‸b")] {
        let mut document = document(before);
        let end = document.put_on_top(0, Fragment::from_text("x"));
        document.put_on_top(end, Fragment::from_text("y"));
        assert_eq!(marked(&document), after);
    }
}

/// Otherwise, undo for a wrong letter could remove a prompt that has just come back.
#[test]
fn undo_doesnt_touch_what_came_by_itself() {
    let mut document = document("‸");
    document.type_text("the ");
    document.type_text("tset");
    let end = document.put_on_top(0, Fragment::from_text("x"));
    document.put_on_top(end, Fragment::from_text("y"));
    assert_eq!(marked(&document), "x\n\ny\n\nthe tset‸");
    assert!(document.undo());
    assert_eq!(marked(&document), "x\n\ny\n\nthe ‸");
    document.put_on_top(0, Fragment::from_text("z"));
    assert!(document.redo());
    assert_eq!(marked(&document), "z\n\nx\n\ny\n\nthe tset‸");
}

/// The path of a file on a device where the agent isn't any more would be wrong wherever it is.
#[test]
fn undo_and_redo_bring_back_what_the_chips_are_now() {
    let check = |document: &Document| {
        check_consistency(document);
        for placed in document.chips() {
            let is_old = matches!(&placed.chip, Chip::File(file) if file.path.starts_with("old"));
            assert!(!is_old, "{:?}", placed.chip);
        }
    };
    for (are_there, expected) in [(true, "see  \u{fffc} ‸"), (false, "see  old/a.rs ‸")] {
        let mut document = document("see ‸");
        for name in ["gone.rs", "a.rs", "b.rs"] {
            document.insert(Fragment::from_chip(Chip::file(&format!("old/{name}"))));
            if name == "gone.rs" {
                document.delete_back();
            }
            document.type_text(" ");
        }
        document.undo();
        document.undo();
        document.change_chips(|chip| {
            let new = format!("new/{}", chip.label());
            are_there.then(|| Chip::file(&new))
        });
        assert_eq!(marked(&document), expected);
        while document.undo() {
            check(&document);
        }
        assert_eq!(marked(&document), "see ‸");
        while document.redo() {
            check(&document);
        }
    }
}
#[test]
fn a_document_brings_along_what_still_has_to_be_pasted_into_it() {
    let mut document = document("a‸b");
    let mut other = super::Document::new(&Fragment::from_text("xy"), Selection::default());
    other.move_to(1);
    let mark = other.mark();
    document.put_above(other);
    assert_eq!(marked(&document), "xy\n\na‸b");
    document.fill(mark, Fragment::from_text("NEW"));
    assert_eq!(marked(&document), "xNEWy\n\na‸b");
}

#[test]
fn an_input_method_shows_a_preview() {
    let mut document = document("a «old» b");
    document.compose("に", None);
    document.compose("にほ", Some(3..3));
    assert_eq!(marked(&document), "a に‸ほ b");
    assert_eq!(document.composing(), Some(2..8));
    document.commit("日本");
    assert_eq!(marked(&document), "a 日本‸ b");
    assert_eq!(document.composing(), None);
    // It's one step, and it also brings back what was selected.
    assert!(document.undo());
    assert_eq!(marked(&document), "a «old» b");
    assert!(!document.undo());
}

#[test]
fn a_cancelled_preview_leaves_nothing() {
    let mut document = document("a‸");
    document.compose("x", None);
    document.compose("", None);
    assert_eq!(marked(&document), "a‸");
    assert_eq!(document.composing(), None);
    assert!(!document.undo());
}

#[test]
fn nothing_interrupts_an_input_method_with_a_loss() {
    for interrupt in [
        |document: &mut Document| document.move_to(0),
        |document: &mut Document| document.finish_composition(),
        |document: &mut Document| document.select_all(),
        |document: &mut Document| _ = document.put_on_top(0, Fragment::from_text("x")),
    ] {
        let mut document = document("a‸");
        document.compose("ㅎ", None);
        document.compose("하", None);
        interrupt(&mut document);
        assert!(document.text().as_str().contains("a하"));
        assert_eq!(document.composing(), None);
    }
}

#[test]
fn what_arrives_late_still_gets_to_its_place() {
    type Meanwhile = fn(&mut Document);
    let nothing: Meanwhile = |_| {};
    let typing: Meanwhile = |document| document.type_text("x");
    let typing_before: Meanwhile = |document| {
        document.move_to(0);
        document.type_text("x");
    };
    for (before, meanwhile, after) in [
        ("a‸b", nothing, "aNEW‸b"),
        ("a«b»c", nothing, "aNEW‸c"),
        ("a‸b", typing, "aNEWx‸b"),
        // It would have replaced the selection, and the typed text would be behind it.
        ("a«b»c", typing, "aNEWx‸c"),
        ("ab‸c", typing_before, "x‸abNEWc"),
        ("ab«c»d", typing_before, "x‸abNEWd"),
        ("ab‸c", Document::delete_back, "aNEW‸c"),
        ("ab‸c", |document| document.select(1, 3), "a«bNEWc»"),
        ("a«bc»d", |document| document.delete_forward(), "aNEW‸d"),
    ] {
        let mut document = document(before);
        let mark = document.mark();
        meanwhile(&mut document);
        document.fill(mark, Fragment::from_text("NEW"));
        assert_eq!(marked(&document), after, "{before:?}");
        assert_eq!(document.marked(mark), None);
        document.fill(mark, Fragment::from_text("again"));
        assert_eq!(marked(&document), after, "{before:?}");
    }
}

#[test]
fn several_pastes_stay_in_their_order() {
    for (before, after) in [("a‸b", "aONETWO‸b"), ("a«b»c", "aONETWO‸c")] {
        for is_first_late in [false, true] {
            let mut document = document(before);
            let one = (document.mark(), Fragment::from_text("ONE"));
            let two = (document.mark(), Fragment::from_text("TWO"));
            let (early, late) = if is_first_late {
                (two, one)
            } else {
                (one, two)
            };
            document.fill(early.0, early.1);
            document.fill(late.0, late.1);
            assert_eq!(marked(&document), after, "{is_first_late}");
        }
    }
}

#[test]
fn a_paste_keeps_its_place_in_a_line_that_gets_bold() {
    let mut document = document("- one ‸two");
    let mark = document.mark();
    document.select(2, 5);
    document.toggle(Style::STRONG);
    assert_eq!(marked(&document), "- **«one»** two");
    document.fill(mark, Fragment::from_text("NEW "));
    assert_eq!(marked(&document), "- **«one»** NEW two");
}

#[test]
fn a_paste_keeps_its_place_in_code_and_through_undo() {
    let paste_after = |text: &str, act: &dyn Fn(&mut Document)| {
        let mut document = document(text);
        let mark = document.mark();
        document.select_all();
        act(&mut document);
        document.fill(mark, Fragment::from_text("NEW "));
        document.text().as_str().to_owned()
    };
    for (text, expected) in [
        ("one ‸two\nthree", "```\none NEW two\nthree\n```"),
        ("‸one\ntwo", "```\nNEW one\ntwo\n```"),
    ] {
        let code = paste_after(text, &|document| document.toggle(Style::CODE));
        assert_eq!(code, expected);
    }
    for style in [Style::CODE, Style::STRONG] {
        let undone = paste_after("one ‸two\nthree", &|document| {
            document.toggle(style);
            document.undo();
        });
        assert_eq!(undone, "one NEW two\nthree");
    }
}

#[test]
fn a_paste_isnt_glued_to_what_comes_above() {
    let mut document = document("‸a");
    let mark = document.mark();
    document.put_on_top(0, Fragment::from_text("x"));
    document.fill(mark, Fragment::from_text("NEW"));
    assert_eq!(marked(&document), "x\n\nNEW‸a");
}

#[test]
fn a_mark_covers_what_is_left_of_it() {
    // The part from 2 to 6, after a part of the text got the length 1.
    for (edit, expected) in [
        (0..1, 2..6),
        (0..2, 1..5),
        (2..2, 3..7),
        (6..6, 2..6),
        (7..9, 2..6),
        (3..5, 2..5),
        (0..4, 1..3),
        (4..8, 2..4),
        (0..8, 0..0),
        (2..6, 2..2),
        (2..4, 3..5),
        (4..6, 2..4),
    ] {
        assert_eq!(moved_mark(&(2..6), &edit, 1), expected, "{edit:?}");
    }
    assert_eq!(moved_mark(&(2..2), &(2..2), 1), 2..2);
    assert_eq!(moved_mark(&(2..2), &(1..2), 1), 2..2);
    assert_eq!(moved_mark(&(2..2), &(1..3), 1), 1..1);
}

fn random_chip(random: &mut Random) -> Fragment {
    let mut fragment = Fragment::from_text(&random.text(3));
    fragment.push(Fragment::from_chip(Chip::file(&random.text(2))));
    fragment.push(Fragment::from_text(&random.text(2)));
    fragment
}

/// Does something that could happen at any moment. Returns how much was put above the rest.
fn act(document: &mut Document, random: &mut Random) -> usize {
    let text = document.text().as_str().to_owned();
    match random.below(27) {
        0..=5 => document.type_text(&random.text(2)),
        6 => document.insert(random_chip(random)),
        7 | 8 => document.new_line(),
        9 | 10 => document.delete_back(),
        11 => document.delete_forward(),
        12 => document.delete_word_back(),
        13 => document.delete_word_forward(),
        14 => document.indent(),
        15 => document.outdent(),
        16 => {
            let styles = [
                Style::STRONG,
                Style::EMPHASIS,
                Style::CODE,
                Style::STRIKETHROUGH,
            ];
            document.toggle(random.one_of(&styles));
        }
        17 => document.compose(&random.text(2), None),
        18 => document.commit(&random.text(2)),
        19 => {
            document.undo();
        }
        20 => {
            document.redo();
        }
        21 => return document.put_on_top(0, random_chip(random)),
        22 => {
            let kind = random.below(3);
            document.change_chips(|chip| match (chip.label().len() + kind) % 3 {
                0 => None,
                1 => Some(Chip::file("new")),
                _ => Some(chip.clone()),
            });
        }
        _ => {
            let anchor = random.position_in(&text);
            let head = random.below(text.len() + 9);
            let head = random.one_of(&[anchor, head]);
            document.select(anchor, head);
        }
    }
    0
}

#[track_caller]
fn check_consistency(document: &Document) {
    let text = document.text().as_str();
    let signs: Vec<usize> = text.match_indices(CHIP).map(|(at, _)| at).collect();
    let chips: Vec<usize> = document.chips().iter().map(|chip| chip.at).collect();
    assert_eq!(chips, signs);
    assert!(document.history.is_counted());

    let fresh = Document::new(&document.content(), document.selection());
    assert_eq!(
        fresh.selection(),
        document.selection(),
        "{:?}",
        marked(document)
    );
    for line in 0..document.text().line_count() {
        assert_eq!(
            document.style(line),
            fresh.style(line),
            "line {line} of {text:?}"
        );
    }
}

#[test]
fn whatever_happens_everything_fits_together_and_can_be_undone() {
    let mut random = Random::new(5);
    for _ in 0..rounds(300) {
        let start = random_chip(&mut random);
        let range = random.range_in(start.text());
        let mut document = Document::new(&start, Selection::default());
        document.select(range.start, range.end);
        let mark = document.mark();
        let first_place = document.marked(mark).unwrap();
        // Nobody can undo what they haven't done.
        let mut above = 0;
        for _ in 0..random.below(80) {
            above += act(&mut document, &mut random);
            check_consistency(&document);
        }
        document.finish_composition();
        while document.redo() {}
        let end = document.text().as_str().to_owned();
        let last_place = document.marked(mark);
        while document.undo() {
            check_consistency(&document);
        }
        assert_eq!(&document.text().as_str()[above..], start.text());
        let first_place = first_place.start + above..first_place.end + above;
        assert_eq!(document.marked(mark), Some(first_place));
        while document.redo() {}
        assert_eq!(document.text().as_str(), end);
        assert_eq!(document.marked(mark), last_place);
    }
}
