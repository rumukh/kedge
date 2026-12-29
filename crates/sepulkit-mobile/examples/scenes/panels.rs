//! Made-up panels, as extensions would describe them.

use std::{io::Cursor, sync::Arc};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use sepulkit_desktop::key::SessionKey;
use sepulkit_link::extensions::parts::Part;
use sepulkit_mobile::{
    message::{Did, PanelKey, Show},
    panel::Panel,
};
use sepulkit_panels::reader::Shown;
use sepulkit_transcript::parts::Sheet;
use serde_json::{Value, json};

/// Their names, and what's in them.
pub fn all() -> [(&'static str, Show); 4] {
    [
        ("panel-todo", open("Todo", &todo(), None, &[])),
        ("panel-sudoku", open("Sudoku", &sudoku(), None, &[])),
        ("panel-time", open("Time", &time(), None, &[])),
        (
            "panel-form",
            open(
                "Deployment",
                &form(),
                Some("The extension has crashed: \"region\" is undefined."),
                &[Did::Check {
                    id: "tests".into(),
                    is_checked: true,
                }],
            ),
        ),
    ]
}

fn open(title: &str, tree: &Value, problem: Option<&str>, does: &[Did]) -> Show {
    let host = serde_json::from_value(json!("3k9q-example")).unwrap();
    let key = PanelKey {
        session: SessionKey::new(&host, "ahp-session:/reply"),
        extension: title.to_lowercase(),
        panel: "main".into(),
    };
    let mut panel = Panel::new(key.clone());
    let part = Part::read(&tree.to_string()).unwrap();
    let shown = Shown {
        title: title.into(),
        sheet: Some(Arc::new(Sheet::live(part, None))),
        problem: problem.map(Into::into),
        keys: title == "Sudoku",
        ..Shown::default()
    };
    panel.show(Arc::new(shown), true);
    for what in does {
        panel.did(what.clone());
    }
    Show::Panel {
        panel: key,
        state: Box::new(panel.take_news().unwrap()),
    }
}

fn column(children: Vec<Value>) -> Value {
    json!({ "kind": "column", "gap": "medium", "children": children })
}

fn row(children: Vec<Value>) -> Value {
    json!({ "kind": "row", "gap": "small", "children": children })
}

fn text(value: &str) -> Value {
    json!({ "kind": "text", "value": value })
}

fn small(value: &str) -> Value {
    json!({ "kind": "text", "value": value, "tone": "muted", "style": "small" })
}

fn heading(value: &str) -> Value {
    json!({ "kind": "text", "value": value, "style": "heading" })
}

fn button(id: &str, label: &str, tone: &str) -> Value {
    json!({ "kind": "button", "id": id, "label": label, "tone": tone })
}

fn todo() -> Value {
    let titles = [
        ("Read a file only when somebody asks for it", true),
        ("Keep an index of all files", true),
        (
            "Make a damaged index anew, and write a line into the log, so that somebody can find out \
             later why the start took so long",
            false,
        ),
        ("Measure it on the server, with a cold disk", false),
        ("Tell the others", false),
    ];
    let rows = titles.iter().enumerate().map(|(index, (title, is_done))| {
        let line = row(vec![
            json!({
                "kind": "checkbox", "id": format!("todos/{index}/done"), "label": title,
                "checked": is_done,
            }),
            json!({ "kind": "spacer" }),
            button(&format!("todos/{index}/remove"), "Remove", "muted"),
        ]);
        json!({ "index": index, "key": index.to_string(), "content": line })
    });
    column(vec![
        json!({
            "kind": "input", "id": "new", "label": "New", "value": "",
            "placeholder": "What has to be done?",
        }),
        json!({ "kind": "list", "id": "todos", "total": 5, "rows": rows.collect::<Vec<_>>() }),
        row(vec![
            small("2 of 5 done"),
            json!({ "kind": "spacer" }),
            button("clear", "Remove what's done", "normal"),
        ]),
    ])
}

fn sudoku() -> Value {
    let given = "53..7....6..195....98....6.8...6...34..8.3..17...2...6.6....28....419..5....8..79";
    let mut kinds = vec![
        json!({}),
        json!({ "notes": ["1", "2", "", "4", "", "", "", "", "9"] }),
        json!({ "text": "4", "color": "accent" }),
        json!({ "text": "2", "color": "bad", "fill": "bad" }),
        json!({ "fill": "accent" }),
    ];
    let mut cells = Vec::new();
    for (index, char) in given.chars().enumerate() {
        let (row, column) = (index / 9, index % 9);
        let kind = match (char, row, column) {
            ('.', 0, 2) => 1,
            ('.', 0, 3) => 2,
            ('.', 1, 1) => 3,
            ('.', _, 4) | ('.', 4, _) => 4,
            ('.', ..) => 0,
            _ => {
                kinds.push(json!({ "text": char.to_string(), "bold": true }));
                kinds.len() - 1
            }
        };
        cells.push(kind);
    }
    let digits: Vec<Value> = (1..=9)
        .map(|it| json!({ "text": it.to_string() }))
        .collect();
    column(vec![
        json!({
            "kind": "board", "id": "game", "label": "Sudoku", "rows": 9, "columns": 9,
            "kinds": kinds, "cells": cells, "groups": [3, 3], "selected": [4, 4], "selects": true,
        }),
        json!({
            "kind": "board", "id": "digits", "label": "Digits", "rows": 1, "columns": 9,
            "kinds": digits, "cells": (0..9).collect::<Vec<_>>(), "lines": "gaps", "clicks": true,
        }),
        row(vec![
            button("notes", "Notes", "accent"),
            button("back", "Undo", "normal"),
            button("hint", "Hint", "normal"),
            json!({ "kind": "spacer" }),
            button("new", "New game", "bad"),
        ]),
        small("51 cells are empty. 12:41"),
    ])
}

fn time() -> Value {
    let mut days = vec![
        json!({}),
        json!({ "corner": "17", "fill": "accent", "bold": true, "text": "Review" }),
    ];
    let mut month = Vec::new();
    for cell in 0..35 {
        let day = cell - 1;
        month.push(match day {
            17 => 1,
            1..=31 => {
                let text = match day {
                    3 => "Team lunch",
                    11 => "Tax",
                    24..=26 => "Christmas",
                    _ => "",
                };
                days.push(json!({ "corner": day.to_string(), "text": text }));
                days.len() - 1
            }
            _ => 0,
        });
    }
    let heat: Vec<Value> = (0..5)
        .map(|level| match level {
            0 => json!({ "title": "Nothing" }),
            _ => json!({
                "fill": "good", "strength": f64::from(level) / 4.0,
                "title": format!("{} hours", level * 2),
            }),
        })
        .collect();
    let weeks: Vec<i32> = (0..7 * 26)
        .map(|cell| (cell * 7 + cell / 5 * 3) % 11 % 5)
        .collect();
    let months = [
        "Jul", "", "", "", "Aug", "", "", "", "Sep", "", "", "", "", "Oct", "", "", "", "Nov",
    ];
    let bars = [40.0, 65.0, 52.0, 88.0, 71.0, 20.0, 12.0];
    let mut shapes: Vec<Value> = bars
        .iter()
        .enumerate()
        .map(|(index, height)| {
            json!({
                "kind": "rectangle", "x": 24.0 + 44.0 * index as f64, "y": 100.0 - height,
                "width": 28, "height": height, "radius": 3,
                "fill": if index == 3 { "warning" } else { "accent" },
            })
        })
        .collect();
    for (index, day) in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"]
        .iter()
        .enumerate()
    {
        shapes.push(json!({
            "kind": "text", "x": 38.0 + 44.0 * index as f64, "y": 116, "text": day, "align": "center",
            "fill": "muted",
        }));
    }
    shapes.push(json!({
        "kind": "line", "points": [[38, 55], [82, 42], [126, 50], [170, 18], [214, 30], [258, 74], [302, 82]],
        "stroke": "#cc3388", "strokeWidth": 2,
    }));
    shapes.push(json!({ "kind": "circle", "x": 170, "y": 18, "radius": 4, "fill": "#cc3388" }));
    let entry = |name: &str, hours: &str, share: &str| {
        json!({
            "index": 0, "key": name,
            "cells": [text(name), text(hours), json!({ "kind": "text", "value": share, "tone": "muted" })],
        })
    };
    let mut rows = vec![
        entry("app", "21.5", "54 %"),
        entry("The website of the club", "12.0", "30 %"),
        entry("Everything else", "6.3", "16 %"),
    ];
    for (index, row) in rows.iter_mut().enumerate() {
        row["index"] = json!(index);
    }
    column(vec![
        heading("December"),
        json!({
            "kind": "board", "id": "month", "label": "December", "rows": 5, "columns": 7,
            "kinds": days, "cells": month, "clicks": true,
            "columnLabels": ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"],
        }),
        heading("This week"),
        json!({
            "kind": "drawing", "width": 336, "height": 122, "label": "Hours on each day", "shapes": shapes,
        }),
        json!({
            "kind": "table", "id": "projects", "total": 3, "rows": rows,
            "columns": [
                { "title": "Project" },
                { "title": "Hours", "align": "right" },
                { "title": "Share", "align": "right" },
            ],
        }),
        json!({
            "kind": "board", "id": "heat", "label": "Hours of the last half year", "rows": 7,
            "columns": 26, "kinds": heat, "cells": weeks, "lines": "gaps",
            "rowLabels": ["Mo", "", "We", "", "Fr", "", ""], "columnLabels": months,
        }),
    ])
}

fn form() -> Value {
    let mut picture = Cursor::new(Vec::new());
    let sky = image::RgbImage::from_fn(120, 40, |x, y| {
        image::Rgb([90, 120 + y as u8, 255 - x as u8])
    });
    sky.write_to(&mut picture, image::ImageFormat::Png).unwrap();
    let rows = (0..4).map(|index| {
        let line = row(vec![
            text(&format!("server-{index:02}.example")),
            json!({ "kind": "spacer" }),
            json!({ "kind": "text", "value": "ready", "tone": "good", "style": "small" }),
        ]);
        json!({ "index": index, "key": index.to_string(), "content": line })
    });
    column(vec![
        json!({
            "kind": "markdown",
            "value": "Brings **version 0.4.1** to the servers. See [the notes](https://example.com/notes).",
        }),
        row(vec![
            json!({
                "kind": "select", "id": "region", "label": "Region", "value": "eu",
                "choices": [{ "value": "eu", "label": "Europe" }, { "value": "us", "label": "America" }],
            }),
            json!({ "kind": "checkbox", "id": "tests", "label": "Run the tests first", "checked": false }),
        ]),
        json!({
            "kind": "input", "id": "why", "label": "What's new", "multiline": true, "listens": true,
            "value": "The start is faster.\nA damaged index is made anew.",
        }),
        row(vec![
            json!({ "kind": "input", "id": "tag", "label": "Tag", "placeholder": "v0.4.1" }),
            button("check", "Check", "normal"),
        ]),
        row(vec![
            button("go", "Deploy", "accent"),
            json!({ "kind": "button", "id": "later", "label": "Later", "disabled": true }),
            button("good", "Approve", "good"),
            button("hold", "Hold", "warning"),
            button("stop", "Roll back", "bad"),
        ]),
        json!({ "kind": "code", "value": "deploy --region eu \\\n  --tag v0.4.1", "language": "sh" }),
        json!({
            "kind": "image", "data": BASE64_STANDARD.encode(picture.into_inner()), "label": "The sky",
            "type": "image/png", "width": 160,
        }),
        json!({ "kind": "list", "id": "servers", "total": 900, "rows": rows.collect::<Vec<_>>(), "selectable": true }),
    ])
}
