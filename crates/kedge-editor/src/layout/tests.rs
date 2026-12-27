use super::{
    row::{Item, What},
    *,
};
use crate::{
    content::Selection,
    fragment::Fragment,
    testing::{Font, Random, rounds},
};

fn document(text: &str) -> Document {
    Document::new(&Fragment::from_text(text), Selection::default())
}

/// The text in each row of the whole document.
fn rows(text: &str, width: f32) -> Vec<String> {
    let mut document = document(text);
    let mut layout = Layout::default();
    layout.update(&mut document, width);
    let from = Source {
        document: &document,
        shaper: &Font::default(),
    };
    let visible = layout.visible(from, f32::MAX);
    let rows = visible.iter().map(|visible| {
        let start = document.text().line_start(visible.line);
        let range = start + visible.row.range.start..start + visible.row.range.end;
        document.text().as_str()[range].to_owned()
    });
    rows.collect()
}

/// What a reader sees from left to right, with the distance from the left edge as spaces.
fn seen(text: &str, width: f32) -> Vec<String> {
    let mut document = document(text);
    let mut layout = Layout::default();
    layout.update(&mut document, width);
    let from = Source {
        document: &document,
        shaper: &Font::default(),
    };
    let visible = layout.visible(from, f32::MAX);
    let rows = visible.iter().map(|visible| {
        let line = document.text().line(visible.line);
        let mut seen = " ".repeat(visible.row.left.max(0.) as usize);
        for item in &visible.row.items {
            let text = &line[item.range.clone()];
            if item.level.is_rtl() {
                seen.extend(text.chars().rev());
            } else {
                seen += text;
            }
        }
        seen
    });
    rows.collect()
}

#[test]
fn rows_end_between_words() {
    assert_eq!(
        rows("the quick brown fox", 10.),
        ["the quick ", "brown fox"]
    );
    assert_eq!(rows("the quick   brown", 9.), ["the quick   ", "brown"]);
    assert_eq!(
        rows("see src/main.rs now", 9.),
        ["see src/", "main.rs ", "now"]
    );
    assert_eq!(rows("日本語を話す", 7.), ["日本語", "を話す"]);
    assert_eq!(rows("", 9.), [""]);
    assert_eq!(rows("a\n\nb\n", 9.), ["a", "", "b", ""]);
}

#[test]
fn a_word_that_is_too_long_is_broken_anywhere() {
    assert_eq!(rows("abcdefghij", 4.), ["abcd", "efgh", "ij"]);
    assert_eq!(rows("ab cdefghij", 4.), ["ab ", "cdef", "ghij"]);
    assert_eq!(rows("👨‍👩‍👧👨‍👩‍👧", 0.5), ["👨‍👩‍👧", "👨‍👩‍👧"]);
}

#[test]
fn bold_text_needs_more_room() {
    assert_eq!(rows("aa **bbbb** cc", 13.), ["aa **bbbb** ", "cc"]);
    assert_eq!(rows("aa bbbb cc", 13.), ["aa bbbb cc"]);
}

#[test]
fn rows_of_a_list_item_start_below_its_text() {
    assert_eq!(seen("- one two three", 8.), ["- one ", "  two ", "  three"]);
    assert_eq!(seen("1. ab cd", 6.), ["1. ab ", "   cd"]);
    assert_eq!(seen("> ab cd", 6.), ["> ab ", "  cd"]);
    assert_eq!(seen("  ab cd", 5.), ["  ab ", "  cd"]);
}

#[test]
fn tabs_go_to_the_next_stop() {
    let mut document = document("```\na\tb\tcdef\tg\n```");
    let mut layout = Layout::default();
    layout.update(&mut document, 100.);
    let from = Source {
        document: &document,
        shaper: &Font::default(),
    };
    let visible = layout.visible(from, 9.);
    let row = &visible[1].row;
    let xs: Vec<f32> = [0, 2, 4, 9].map(|at| row.x_of(at, true)).into();
    assert_eq!(xs, [0., 4., 8., 16.]);
}

#[test]
fn text_can_run_from_right_to_left() {
    // Hebrew letters in the order of the alphabet, so that it's easy to see where they are.
    assert_eq!(seen("אבג דהו", 10.), ["   והד גבא"]);
    // The space between the words is at the left end of the first row.
    assert_eq!(seen("אבג דהו", 5.), ["  גבא", "  והד"]);
    // Latin words in it still run from left to right, with the numbers after them.
    assert_eq!(seen("אב abc 12!", 12.), ["  !abc 12 בא"]);
    assert_eq!(seen("אב 12!", 12.), ["      !12 בא"]);
    // The first letter decides about the direction of the line.
    assert_eq!(seen("a אב ג! b", 20.), ["a ג בא! b"]);
    assert_eq!(seen("- אב", 6.), ["  בא -"]);
    // Without letters, it's the same direction as above.
    assert_eq!(seen("אב\n12", 4.), ["  בא", "  12"]);
    // Code always starts on the left.
    assert_eq!(seen("```\nאב = a\n```", 9.)[1], "בא = a");
}

/// Goes through all rows, with the row and the text of its line.
fn each_row(document: &Document, width: f32, mut check: impl FnMut(&Visible<String>, &str)) {
    let mut copy = Document::new(&document.content(), Selection::default());
    let mut layout = Layout::default();
    layout.update(&mut copy, width);
    let from = Source {
        document: &copy,
        shaper: &Font::default(),
    };
    for visible in layout.visible(from, f32::MAX) {
        check(&visible, copy.text().line(visible.line));
    }
}

fn random_document(random: &mut Random, pieces: usize) -> Document {
    let mut content = Fragment::from_text(&random.text(pieces));
    if random.below(2) == 0 {
        content.push(Fragment::from_chip(Chip::file("a/b.rs")));
        content.push(Fragment::from_text(&random.text(pieces)));
    }
    Document::new(&content, Selection::default())
}

#[test]
fn rows_have_everything_once_and_fit_into_the_view() {
    let mut random = Random::new(6);
    for _ in 0..rounds(2_000) {
        let document = random_document(&mut random, 40);
        let width = 1. + random.below(30) as f32;
        let mut end = (0, 0);
        each_row(&document, width, |visible, line| {
            let row = &visible.row;
            if visible.index > 0 {
                assert_eq!((visible.line, row.range.start), end);
            } else {
                assert_eq!(row.range.start, 0);
            }
            end = (visible.line, row.range.end);

            let mut bytes: Vec<_> = row.items.iter().map(|item| item.range.clone()).collect();
            bytes.sort_by_key(|range| range.start);
            let mut at = row.range.start;
            for range in bytes {
                assert_eq!(range.start, at);
                at = range.end;
            }
            assert_eq!(at, row.range.end);

            // Only spaces and what can't be divided may stick out.
            let mut characters = row.characters();
            characters.sort_by_key(|character| character.range.start);
            let is_space = |c: &row::Character| line[c.range.clone()].starts_with([' ', '\t']);
            while characters.last().is_some_and(is_space) {
                characters.pop();
            }
            let used: f32 = characters.iter().map(|c| c.right - c.left).sum();
            assert!(
                used <= width + 0.01 || characters.len() == 1,
                "{used} of {width} in {line:?}"
            );
        });
    }
}

#[test]
fn every_place_for_the_cursor_can_be_clicked() {
    let mut random = Random::new(7);
    for _ in 0..rounds(2_000) {
        let document = random_document(&mut random, 12);
        each_row(&document, 1. + random.below(20) as f32, |visible, line| {
            let row = &visible.row;
            for character in row.characters() {
                let width = character.right - character.left;
                for (x, is_right) in [
                    (character.left + width / 4., false),
                    (character.right - width / 4., true),
                ] {
                    if width == 0. {
                        continue;
                    }
                    let (byte, is_before) = row.hit(x);
                    let edge = if is_right {
                        character.right
                    } else {
                        character.left
                    };
                    let drawn = row.x_of(byte, is_before);
                    assert!((drawn - edge).abs() < 0.01, "{drawn} {edge} in {line:?}");
                    let found = row.character_at(x).map(|found| found.range);
                    assert_eq!(found, Some(character.range.clone()));
                }
            }
        });
    }
}

#[test]
fn the_arrows_get_everywhere_and_back() {
    let mut random = Random::new(8);
    for _ in 0..rounds(1_000) {
        let mut document = random_document(&mut random, 12);
        let width = 1. + random.below(20) as f32;
        let mut layout = Layout::default();
        layout.update(&mut document, width);
        let from = Source {
            document: &document,
            shaper: &Font::default(),
        };
        let len = document.text().len();
        let is_plain = !document
            .text()
            .as_str()
            .contains(|c: char| matches!(c, '\u{590}'..='\u{6ff}'));

        // In text that runs from left to right, the right arrow passes everything once.
        if is_plain {
            let mut caret = Caret::default();
            let mut steps = 0;
            while caret.position < len {
                let next = layout.move_by_character(from, caret, true);
                let expected = next_character(document.text().as_str(), caret.position);
                assert_eq!(next.position, expected, "{:?}", document.text().as_str());
                caret = next;
                steps += 1;
            }
            for _ in 0..steps {
                let next = layout.move_by_character(from, caret, false);
                assert!(next.position < caret.position);
                caret = next;
            }
            assert_eq!(caret.position, 0);
            continue;
        }

        // Otherwise it moves to the right within a row, and leaves it at the end.
        for (start, _) in document.text().as_str().char_indices() {
            let start = crate::boundaries::floor_character(document.text().as_str(), start);
            let mut caret = Caret {
                position: start,
                is_before: random.below(2) == 0,
            };
            let index = document.text().line_at(start);
            let mut last = f32::MIN;
            for _ in 0..document.text().line(index).len() + 2 {
                let (Location { x, .. }, row) = layout.caret_row(from, caret);
                assert!(x >= last - 0.01, "{x} after {last}");
                let next = layout.move_by_character(from, caret, true);
                let (_, next_row) = layout.caret_row(from, next);
                let is_same_line = document.text().line_at(next.position) == index;
                if next == caret || !is_same_line || next_row.range != row.range {
                    break;
                }
                (caret, last) = (next, x);
            }
        }
    }
}

#[test]
fn up_and_down_keep_the_distance_from_the_edge() {
    let mut document = document("one two\nthree\n\nfour five six");
    let mut layout = Layout::default();
    layout.update(&mut document, 10.);
    let from = Source {
        document: &document,
        shaper: &Font::default(),
    };
    let mut caret = Caret {
        position: 6,
        is_before: false,
    };
    let mut positions = Vec::new();
    while let Some(next) = layout.move_by_rows(from, caret, 1, 6.) {
        positions.push(next.position);
        caret = next;
    }
    assert_eq!(positions, [13, 14, 21, 28]);
    let first = layout.move_by_rows(from, caret, -99, 6.).unwrap();
    assert_eq!(first.position, 6);
    assert_eq!(layout.move_by_rows(from, first, -1, 6.), None);
}

#[test]
fn a_point_leads_to_the_place_that_is_drawn_there() {
    let mut random = Random::new(12);
    for _ in 0..rounds(300) {
        let mut document = random_document(&mut random, 30);
        let mut layout = Layout::default();
        layout.update(&mut document, 1. + random.below(20) as f32);
        let from = Source {
            document: &document,
            shaper: &Font::default(),
        };
        layout.scroll(from, random.below(50) as f32 / 10.);
        for Visible {
            line,
            index,
            y,
            row,
        } in layout.visible(from, 4.)
        {
            let x = row.left - 1. + random.below(200) as f32 / 10.;
            let hit = layout.hit(from, x, y + 0.5);
            let location = layout.locate(from, hit.caret);
            assert_eq!((location.line, location.row), (line, index));
            assert!((layout.distance(from, location) - y).abs() < 0.001);
            let is_at_edge = hit.character.as_ref().is_none_or(|Under { range, .. }| {
                [range.start, range.end].contains(&hit.caret.position)
            });
            assert!(is_at_edge);
            assert_eq!(hit.character.is_some(), row.left <= x && x < row.right);
        }
    }
}

#[test]
fn there_is_nothing_below_the_last_row() {
    let mut document = document("ab\ncd");
    let mut layout = Layout::default();
    layout.update(&mut document, 9.);
    let from = Source {
        document: &document,
        shaper: &Font::default(),
    };
    let hit = layout.hit(from, 0.2, 7.);
    assert_eq!((hit.caret.position, hit.character), (3, None));
    let hit = layout.hit(from, 0.2, 1.9);
    let character = Under {
        range: 3..4,
        edges: 0. ..1.,
        is_in_the_middle: true,
    };
    assert_eq!((hit.caret.position, hit.character), (3, Some(character)));
    assert_eq!(layout.hit(from, 0.2, -5.).caret.position, 0);
}

#[test]
fn another_document_starts_at_its_top() {
    let mut first = document(&"a\n".repeat(50));
    let mut layout = Layout::default();
    layout.update(&mut first, 9.);
    let font = Font::default();
    let from = Source {
        document: &first,
        shaper: &font,
    };
    layout.scroll(from, 20.);
    let mut second = document("b\nc");
    layout.update(&mut second, 9.);
    assert_eq!(top_text(&mut layout, &second, &font, 5.), "b");
}

#[test]
fn a_position_between_two_rows_is_in_both() {
    let mut document = document("aaa bbb");
    let mut layout = Layout::default();
    layout.update(&mut document, 4.);
    let from = Source {
        document: &document,
        shaper: &Font::default(),
    };
    let end = Caret {
        position: 4,
        is_before: false,
    };
    let start = Caret {
        is_before: true,
        ..end
    };
    assert_eq!(layout.caret_row(from, end).1.range, 0..4);
    assert_eq!(layout.caret_row(from, start).1.range, 4..7);
    assert_eq!(layout.row_edge(from, start, false), start);
    assert_eq!(layout.row_edge(from, end, false).position, 0);
    assert_eq!(layout.row_edge(from, end, true), end);
}

#[test]
fn a_selection_can_be_in_several_places() {
    let mut document = document("ab אבג cd");
    let mut layout = Layout::default();
    layout.update(&mut document, 20.);
    let from = Source {
        document: &document,
        shaper: &Font::default(),
    };
    let row = &layout.visible(from, 1.)[0].row;
    // `b`, the space and the first Hebrew letter, which is on the right of the others.
    assert_eq!(row.parts(&(1..5)), [1. ..3., 5. ..6.]);
    assert_eq!(row.parts(&(0..12)), [0. ..9.]);
    assert!(row.parts(&(3..3)).is_empty());
}

fn random_edit(document: &mut Document, random: &mut Random) {
    let text = document.text().as_str().to_owned();
    let range = random.range_in(&text);
    document.select(range.start, range.end);
    match random.below(6) {
        0 => document.new_line(),
        1 => document.delete_back(),
        2 => {
            document.undo();
        }
        _ => document.type_text(&random.text(4)),
    }
}

/// What the rows consist of, to compare two layouts.
fn describe(visible: &[Visible<String>]) -> Vec<String> {
    let rows = visible.iter().map(|visible| {
        let Visible {
            line, index, row, ..
        } = visible;
        let items: Vec<String> = row
            .items
            .iter()
            .map(|item| {
                let glyphs = match &item.what {
                    What::Text(run) => run.glyphs().map_or("guessed", String::as_str),
                    What::Chip => "chip",
                    What::Tab => "tab",
                };
                let Item { range, x, face, .. } = item;
                format!("{range:?} {x:.1} {face:?} {glyphs:?}")
            })
            .collect();
        format!("{line} {index} {:?} {items:?}", row.range)
    });
    rows.collect()
}

#[test]
fn rows_after_an_edit_are_the_same_as_new_ones() {
    let mut random = Random::new(9);
    for _ in 0..rounds(200) {
        let mut document = random_document(&mut random, 30);
        let mut layout = Layout::default();
        let mut width = 12.;
        for _ in 0..40 {
            random_edit(&mut document, &mut random);
            if random.below(10) == 0 {
                width = 1. + random.below(30) as f32;
            }
            layout.update(&mut document, width);
            let shaper = Font::default();
            let from = Source {
                document: &document,
                shaper: &shaper,
            };
            let changed = describe(&layout.visible(from, f32::MAX));

            let mut fresh = Document::new(&document.content(), Selection::default());
            let mut new = Layout::default();
            new.update(&mut fresh, width);
            let from = Source {
                document: &fresh,
                shaper: &shaper,
            };
            assert_eq!(changed, describe(&new.visible(from, f32::MAX)));
        }
    }
}

#[test]
fn a_key_press_in_a_long_line_shapes_only_one_piece() {
    for text in [
        "please look at the parser and what it does with this ".repeat(2_000),
        "a1b2c3d4e5".repeat(10_000),
        "日本語のとても長い一行".repeat(3_000),
        "ארוכה מאוד ".repeat(5_000),
    ] {
        let mut document = document(&text);
        let mut layout = Layout::default();
        let font = Font::default();
        for place in [text.len(), 0, text.len() / 2] {
            document.move_to(place);
            for round in 0..5 {
                document.type_text("x");
                font.shaped.set(0);
                layout.update(&mut document, 100.);
                let from = Source {
                    document: &document,
                    shaper: &font,
                };
                let caret = Caret {
                    position: document.head(),
                    is_before: false,
                };
                layout.reveal(from, caret, 10.);
                let visible = layout.visible(from, 10.);
                assert_eq!(visible.len(), 10);
                let shaped = font.shaped.get();
                let limit = if round == 0 { 60 } else { 6 };
                assert!(shaped <= limit, "{shaped} pieces in round {round}");
            }
        }
    }
}

#[test]
fn guesses_become_facts_in_spare_time() {
    let text = "some words that are here to fill a very long line ".repeat(400);
    let mut document = document(&format!("{text}\nshort\n{text}"));
    let mut layout = Layout::default();
    layout.update(&mut document, 80.);
    let font = Font {
        error: 0.1,
        ..Font::default()
    };
    let from = Source {
        document: &document,
        shaper: &font,
    };
    // Look at the end, where the rows depend on all the guesses before.
    let end = Caret {
        position: document.text().len(),
        is_before: false,
    };
    layout.reveal(from, end, 5.);
    layout.visible(from, 5.);
    let guessed = layout.extent(from).1;

    let mut rounds = 0;
    loop {
        let mut steps = 10;
        let mut has_time = || {
            steps -= 1;
            steps >= 0
        };
        if !layout.improve(from, &mut has_time) {
            break;
        }
        rounds += 1;
        assert!(rounds < 1_000);
    }
    assert!(rounds > 5);

    let mut copy = Document::new(&document.content(), Selection::default());
    let mut exact = Layout::default();
    exact.update(&mut copy, 80.);
    let all = exact.visible(from, f32::MAX);
    assert_eq!(layout.extent(from).1, all.len() as f32);
    assert!(guessed > all.len() as f32);
    layout.reveal(from, end, 5.);
    let last = describe(&layout.visible(from, 5.));
    assert_eq!(last, describe(&all[all.len() - 5..]));
}

/// The document's text in the first visible row.
fn top_text(layout: &mut Layout<String>, document: &Document, font: &Font, height: f32) -> String {
    let from = Source {
        document,
        shaper: font,
    };
    let visible = layout.visible(from, height);
    let start = document.text().line_start(visible[0].line);
    let range = &visible[0].row.range;
    document.text().as_str()[start + range.start..start + range.end].to_owned()
}

#[test]
fn what_is_visible_doesnt_move_when_something_changes_above() {
    let lines: Vec<String> = (0..100)
        .map(|line| format!("line {line} of many"))
        .collect();
    let mut document = document(&lines.join("\n"));
    let font = Font::default();
    let mut layout = Layout::default();
    layout.update(&mut document, 30.);
    let from = Source {
        document: &document,
        shaper: &font,
    };
    layout.scroll(from, 50.5);
    assert_eq!(layout.extent(from), (50.5, 100.));
    assert_eq!(
        top_text(&mut layout, &document, &font, 10.),
        "line 50 of many"
    );

    document.move_to(0);
    document.insert(Fragment::from_text("a\nb\nc\n"));
    layout.update(&mut document, 30.);
    assert_eq!(
        top_text(&mut layout, &document, &font, 10.),
        "line 50 of many"
    );
    // A narrow view needs more rows above, but the same text stays at the top.
    layout.update(&mut document, 8.);
    assert_eq!(top_text(&mut layout, &document, &font, 10.), "line 50 ");
}

#[test]
fn scrolling_ends_where_the_text_ends() {
    let mut document = document(&"a\n".repeat(20));
    let font = Font::default();
    let mut layout = Layout::default();
    layout.update(&mut document, 30.);
    let from = Source {
        document: &document,
        shaper: &font,
    };
    layout.scroll(from, 1_000.);
    let visible = layout.visible(from, 5.);
    assert_eq!((visible[0].line, visible[0].y), (16, 0.));
    layout.scroll(from, -2.5);
    assert_eq!(layout.visible(from, 5.)[0].y, -0.5);
    layout.scroll(from, -1_000.);
    assert_eq!(layout.visible(from, 5.)[0].line, 0);
    layout.scroll_to(from, 7.25);
    assert_eq!(layout.extent(from), (7.25, 21.));

    // If everything fits, there's nothing to scroll.
    layout.scroll(from, 3.);
    let visible = layout.visible(from, 30.);
    assert_eq!((visible[0].line, visible[0].y, visible.len()), (0, 0., 21));
}

#[test]
fn the_view_follows_the_cursor_as_little_as_possible() {
    let mut document = document(&"a\n".repeat(50));
    let font = Font::default();
    let mut layout = Layout::default();
    layout.update(&mut document, 30.);
    let from = Source {
        document: &document,
        shaper: &font,
    };
    let mut top_after = |line: usize| {
        let caret = Caret {
            position: line * 2,
            is_before: false,
        };
        layout.reveal(from, caret, 10.);
        layout.visible(from, 10.)[0].line
    };
    assert_eq!(top_after(5), 0);
    assert_eq!(top_after(10), 1);
    assert_eq!(top_after(40), 31);
    assert_eq!(top_after(35), 31);
    assert_eq!(top_after(3), 3);
}

#[test]
fn the_height_is_counted_up_to_a_limit() {
    let mut document = document(&"a\n".repeat(10_000));
    let font = Font::default();
    let mut layout = Layout::default();
    layout.update(&mut document, 30.);
    let from = Source {
        document: &document,
        shaper: &font,
    };
    assert_eq!(layout.count_rows(from, 12), 12);
    assert!(font.shaped.get() <= 12);
}
