use serde_json::{Value, json};

use super::*;

fn part(part: Value) -> Part {
    Part::read(&part.to_string()).unwrap()
}

fn live(tree: Value) -> Sheet {
    Sheet::live(part(tree), None)
}

fn text(value: &str) -> Value {
    json!({ "kind": "text", "value": value })
}

/// What can be read in each row.
fn read(sheet: &Sheet) -> Vec<String> {
    let rows = sheet.rows().into_iter().map(|row| match &*row.content {
        Content::View(view) => view.copy(&(0..view.length())),
        content => content.text().map_or("-", |text| text.text()).to_owned(),
    });
    rows.collect()
}

fn gaps(sheet: &Sheet) -> Vec<Gap> {
    sheet.rows().iter().map(|row| row.gap).collect()
}

fn list(total: usize, there: Range<usize>, selectable: bool) -> Value {
    let row = |index: usize| {
        let row = json!({ "kind": "row", "children": [
            { "kind": "checkbox", "id": format!("l/{index}/done"), "label": "x", "checked": false },
            { "kind": "text", "value": format!("Row {index}") },
        ] });
        json!({ "index": index, "key": format!("k{index}"), "content": row })
    };
    let rows: Vec<Value> = there.map(row).collect();
    json!({ "kind": "list", "id": "l", "total": total, "rows": rows, "selectable": selectable })
}

#[test]
fn columns_are_divided_and_rows_stay_together() {
    let sheet = live(json!({ "kind": "column", "gap": "large", "children": [
        { "kind": "row", "children": [text("left"), { "kind": "spacer" }, text("right")] },
        { "kind": "column", "gap": "none", "children": [text("one"), text("two")] },
        { "kind": "markdown", "value": "# Title\n\nSome **words**." },
        { "kind": "code", "value": "let a = 1;", "language": "rs" },
    ] }));
    let expected = [
        "left right",
        "one",
        "two",
        "Title",
        "Some words.",
        "let a = 1;",
    ];
    assert_eq!(read(&sheet), expected);
    let expected = [
        Gap::None,
        Gap::Large,
        Gap::None,
        Gap::Large,
        Gap::Medium,
        Gap::Large,
    ];
    assert_eq!(gaps(&sheet), expected);
    assert!(sheet.lists.is_empty());
}

#[test]
fn only_what_somebody_has_asked_for_is_there() {
    let sheet =
        live(json!({ "kind": "column", "children": [text("head"), list(300, 0..3, false)] }));
    assert_eq!(sheet.rows().len(), 301);
    assert_eq!(read(&sheet)[..4], ["head", "Row 0", "Row 1", "Row 2"]);
    let missing = |rows: Range<usize>| {
        let missing = sheet.missing(&rows);
        missing.into_iter().map(|(_, rows)| rows).next()
    };
    assert_eq!(missing(0..4), None);
    assert_eq!(missing(2..7), Some(vec![3, 4, 5]));
    assert_eq!(missing(299..400), Some(vec![298, 299]));

    let listed = sheet.listed(&(0..4));
    assert_eq!((listed.len(), &listed["l"]), (1, &vec![0, 1, 2]));
    assert!(!sheet.is_complete());

    // Later, others are there.
    let later = Sheet::live(part(list(300, 200..202, false)), Some(&sheet));
    assert_eq!(later.missing(&(198..203))[0].1, [198, 199, 202]);
    assert!(live(list(3, 0..3, false)).is_complete());
}

#[test]
fn a_row_is_the_same_wherever_it_moves() {
    let rows = |tree: Value| live(tree).rows();
    let before = rows(list(3, 0..3, false));
    let mut moved = list(3, 0..3, false);
    let moving = moved["rows"].as_array_mut().unwrap();
    moving.swap(0, 2);
    for (index, row) in moving.iter_mut().enumerate() {
        row["index"] = index.into();
    }
    let after = rows(moved);
    assert_eq!((after[0].key, after[2].key), (before[2].key, before[0].key));
    assert_eq!(after[0].content, before[2].content);
}

#[test]
fn a_huge_list_needs_little() {
    let sheet = live(list(4_000_000_000, 0..1, false));
    let rows = sheet.rows();
    assert_eq!(rows.len(), MOST_ROWS + 1);
    assert_eq!(read(&sheet)[MOST_ROWS], "… and 3,999,900,000 more rows");
}

#[test]
fn what_the_user_can_touch_is_found_with_its_row() {
    let tree = json!({ "kind": "column", "children": [
        { "kind": "row", "children": [
            { "kind": "input", "id": "draft", "label": "New" },
            { "kind": "button", "id": "add", "label": "Add" },
        ] },
        list(2, 0..2, true),
    ] });
    let sheet = live(tree.clone());
    let rows = sheet.rows();
    for (row, id) in [(0, "draft"), (0, "add"), (1, "l/0/done"), (2, "l/1/done")] {
        let (key, part) = sheet.control(id).unwrap();
        assert_eq!((key, part.id()), (rows[row].key, Some(id)));
    }
    assert!(sheet.control("l/2/done").is_none());
    let Content::View(view) = &*rows[2].content else {
        panic!()
    };
    assert_eq!(
        (&*view.entries[0].key, &*view.name(&view.root)),
        ("k1", "Row 1")
    );

    // What a tool shows is only there to look at.
    let still = Sheet::still(part(tree));
    assert!(still.control("draft").is_none());
    assert_eq!(read(&still), ["New Add", "x Row 0", "x Row 1"]);
    let Content::View(view) = &*still.rows()[2].content else {
        panic!()
    };
    assert!(view.entries.is_empty());
}

#[test]
fn a_table_has_common_columns_and_copies_as_cells() {
    let cell = |text: &str| json!({ "kind": "text", "value": text });
    let table = json!({
        "kind": "table", "id": "t", "total": 2,
        "columns": [{ "title": "Name" }, { "title": "Cost", "align": "right" }],
        "rows": [
            { "index": 0, "key": "a", "cells": [cell("A long name of something"), cell("1")] },
            { "index": 1, "key": "b", "cells": [cell("B"), null] },
        ],
    });
    let sheet = live(table.clone());
    assert_eq!(
        read(&sheet),
        ["Name\tCost", "A long name of something\t1", "B"]
    );
    let rows = sheet.rows();
    let columns = |row: usize| match &*rows[row].content {
        Content::View(View {
            root: Node::Cells { columns, .. },
            ..
        }) => columns.clone(),
        _ => panic!(),
    };
    assert!(Arc::ptr_eq(&columns(0), &columns(2)));
    let [name, cost] = &columns(0)[..] else {
        panic!()
    };
    assert!(name.most > 8.0 && cost.most < 4.0);
    assert_eq!(cost.alignment, Alignment::Right);

    // Beside something else, it's drawn as a whole.
    let beside = live(json!({ "kind": "row", "children": [text("Costs"), table] }));
    assert_eq!(
        read(&beside),
        ["Costs Name\tCost\nA long name of something\t1\nB"]
    );
}

#[test]
fn empty_and_unknown_things_have_words() {
    let sheet = live(json!({ "kind": "column", "children": [
        { "kind": "list", "id": "l", "total": 0, "rows": [], "empty": "Nothing to do" },
        { "kind": "diff", "before": "a", "after": "a" },
        { "kind": "hologram" },
        { "kind": "image", "data": "?", "type": "image/png", "label": "A cat" },
    ] }));
    let expected = [
        "Nothing to do",
        "Nothing has changed.",
        "Something that this version of Sepulkit doesn't know",
        "A cat: This picture is damaged.",
    ];
    assert_eq!(read(&sheet), expected);
}

#[test]
fn nothing_is_what_it_does_not_look_like() {
    let sheet = live(json!({ "kind": "column", "children": [
        text("safe\u{202e}txt"),
        { "kind": "link", "label": "https://good.example", "url": "https://evil.example/x" },
        { "kind": "link", "label": "The docs", "url": "https://docs.example" },
        { "kind": "link", "label": "Odd", "url": "file://server/share" },
    ] }));
    let shown: Vec<String> = sheet
        .rows()
        .iter()
        .map(|row| match &*row.content {
            Content::View(view) => view.texts()[0].rich.text().to_owned(),
            _ => panic!(),
        })
        .collect();
    let expected = [
        "safe[U+202E]txt",
        "https://good.example (evil.example)",
        "The docs",
        "Odd (file://server/share)",
    ];
    assert_eq!(shown, expected);
}

#[test]
fn a_part_of_several_texts_is_copied_with_what_separates_them() {
    let sheet = live(json!({ "kind": "row", "children": [
        { "kind": "column", "children": [text("first"), text("second")] },
        text("third"),
    ] }));
    let rows = sheet.rows();
    let Content::View(view) = &*rows[0].content else {
        panic!()
    };
    assert_eq!(view.copy(&(0..view.length())), "first\nsecond third");
    assert_eq!(view.copy(&(2..9)), "rst\nsec");
    assert_eq!(view.text_at(0), Some(0));
    assert_eq!(view.text_at(5), Some(0));
    assert_eq!(view.text_at(6), Some(1));
    assert_eq!(view.text_at(99), None);
}

#[test]
fn long_code_beside_something_says_how_much_is_missing() {
    let lines: Vec<String> = (0..100).map(|line| format!("line {line}")).collect();
    let code = json!({ "kind": "code", "value": lines.join("\n") });
    let sheet = live(json!({ "kind": "row", "children": [text("a"), code] }));
    let read = &read(&sheet)[0];
    assert!(read.starts_with("a line 0\nline 1\n"), "{read}");
    assert!(read.ends_with("line 39\n… and 60 more lines"), "{read}");
}
