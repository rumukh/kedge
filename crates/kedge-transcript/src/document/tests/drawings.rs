use super::*;
use crate::{
    document::drawing::first_to_show,
    drawings::{Order, Painter, Painters, Subject, make},
    markdown::Markdown,
    parts::Sheet,
    random::any_view,
    select::{Place as Chosen, Selection, Unit},
};

const TABLE: &str = "```csv\nday,cost\nMon,3\n```";

/// One row for each line of the code.
fn drawing(code: &str) -> String {
    let lines = code
        .lines()
        .map(|line| json!({ "kind": "text", "value": format!("<{line}>") }));
    json!({ "kind": "column", "children": lines.collect::<Vec<_>>() }).to_string()
}

impl Follower {
    /// Somebody sees all rows. Returns what has to be drawn then.
    fn see(&mut self) -> Vec<Order> {
        let orders = self.document.see(0..self.document.rows().len());
        assert_eq!(self.document.see(0..self.document.rows().len()), []);
        orders
    }

    fn drawn(&mut self, order: &Order, result: Result<Sheet, String>) {
        let changes = self.document.drawn(order, result);
        self.apply(changes);
    }

    /// The extension draws this.
    fn draw(&mut self, order: &Order, tree: &str) {
        self.drawn(order, make(&order.subject, tree));
    }

    /// The same, and draws it.
    fn see_and_draw(&mut self) -> usize {
        let orders = self.see();
        for order in &orders {
            let json = match &*order.subject {
                Subject::Code { code, .. } => drawing(code),
                Subject::Details(json) => json.clone(),
                Subject::Far(read) => {
                    let view = json!({ "kind": "text", "value": read.uri });
                    json!({ "extension": "charts", "view": view }).to_string()
                }
            };
            self.draw(order, &json);
        }
        orders.len()
    }

    fn toggle(&mut self, row: usize) {
        let key = self.document.rows()[row].key;
        let changes = self.document.toggle(key);
        self.apply(changes);
    }

    fn show(&self) -> Vec<String> {
        show(&self.document)
    }
}

fn text(value: &str) -> serde_json::Value {
    json!({ "kind": "text", "value": value })
}

#[test]
fn only_the_newest_result_of_a_tool_is_visible_without_a_click() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Go");
    chat.show("charts.costs", text("One"));
    follower.check(&chat);
    let expected = [
        "=> Go",
        "#v Done: Use charts.costs {\"days\":7} 200 ms",
        ",from charts",
        ",view ",
        ":working",
    ];
    assert_eq!(follower.show(), expected);
    assert_eq!(follower.see_and_draw(), 1);
    assert_eq!(follower.show()[3], ",view One");

    chat.command("one", "", 0, 100);
    chat.show("charts.costs", text("Two"));
    chat.show("charts.days", text("Three"));
    follower.update(&chat);
    assert_eq!(follower.see_and_draw(), 2);
    let expected = [
        "=> Go",
        "#> Done: Use charts.costs {\"days\":7} 200 ms",
        ".> Done: Run one 100 ms",
        ".v Done: Use charts.costs {\"days\":7} 200 ms",
        ",from charts",
        ",view Two",
        ":v Done: Use charts.days {\"days\":7} 200 ms",
        ",from charts",
        ",view Three",
        ":working",
    ];
    assert_eq!(follower.show(), expected);

    // Hundreds of them don't hide what the agent says.
    for number in 0..100 {
        chat.show("charts.costs", text(&number.to_string()));
    }
    chat.say("Done.");
    chat.end(1_000);
    follower.update(&chat);
    assert_eq!(follower.see_and_draw(), 1);
    let expected = [
        "=> Go",
        "#> group: 1 command, 2 other calls 500 ms",
        ".v Done: Use charts.days {\"days\":7} 200 ms",
        ",from charts",
        ",view Three",
        ":> group: 99 other calls 19800 ms",
        ".v Done: Use charts.costs {\"days\":7} 200 ms",
        ",from charts",
        ",view 99",
        ":text Done.",
        ":Done claude-opus-5.6, 1 s",
    ];
    assert_eq!(follower.show(), expected);

    // A click closes it, and another one opens everything.
    follower.toggle(6);
    assert_eq!(
        follower.show()[6],
        ".> Done: Use charts.costs {\"days\":7} 200 ms"
    );
    assert_eq!(follower.show()[7], ":text Done.");
    follower.toggle(6);
    let expected = [
        ".v Done: Use charts.costs {\"days\":7} 200 ms",
        ",  detail tool: charts.costs\ndays: 7",
        ",  detail For the agent",
        ",from charts",
        ",view 99",
        ":text Done.",
    ];
    assert_eq!(follower.show()[6..12], expected);

    // An older one is there when somebody opens it, and stays there.
    follower.toggle(1);
    follower.toggle(2);
    follower.see_and_draw();
    let expected = [
        "#v group: 1 command, 2 other calls 500 ms",
        ".  v Done: Use charts.costs {\"days\":7} 200 ms",
        ",    detail tool: charts.costs\ndays: 7",
        ",    detail For the agent",
        ",  from charts",
        ",  view One",
        ":  > Done: Run one 100 ms",
    ];
    assert_eq!(follower.show()[1..8], expected);
    follower.toggle(1);
    assert_eq!(
        follower.show()[1..6],
        [
            "#> group: 1 command, 2 other calls 500 ms",
            ".  v Done: Use charts.costs {\"days\":7} 200 ms",
            ",    detail tool: charts.costs\ndays: 7",
            ",    detail For the agent",
            ",  from charts",
        ]
    );
}

#[test]
fn a_large_result_is_loaded_when_somebody_sees_it() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Go");
    chat.show_large("charts.costs", "x:/1");
    follower.check(&chat);
    assert_eq!(follower.show()[2..4], [",from charts", ",view "]);
    assert_eq!(follower.document.take_wanted(), []);
    let orders = follower.see();
    let Subject::Far(read) = &*orders[0].subject else {
        panic!("{orders:?}");
    };
    assert_eq!(
        (&*read.uri, read.position, read.length),
        ("x:/1", None, None)
    );

    // It can fail, and then it's tried again when somebody opens it again.
    follower.drawn(&orders[0], Err("Lost".into()));
    let problem = ",detail This can't be shown: Lost";
    assert_eq!(follower.show()[2..4], [",from charts", problem]);
    assert_eq!(follower.see(), []);
    follower.toggle(1);
    assert_eq!(follower.show().len(), 3);
    follower.toggle(1);
    assert_eq!(follower.see_and_draw(), 1);
    assert_eq!(follower.show()[4..6], [",from charts", ",view x:/1"]);
}

#[test]
fn a_result_without_anything_to_see_is_like_any_other() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Go");
    chat.show("todo.add", serde_json::Value::Null);
    follower.check(&chat);
    let expected = [
        "=> Go",
        "#> Done: Use todo.add {\"days\":7} 200 ms",
        ":working",
    ];
    assert_eq!(follower.show(), expected);
    chat.show("todo.list", json!({ "kind": "column", "children": [] }));
    follower.update(&chat);
    assert_eq!(follower.see_and_draw(), 1);
    assert_eq!(
        follower.show()[2],
        ".> Done: Use todo.list {\"days\":7} 200 ms"
    );
    // What nobody can draw says so.
    chat.show("todo.big", json!({ "kind": "column" }));
    follower.update(&chat);
    follower.see_and_draw();
    let shown = follower.show();
    assert!(shown[4].starts_with(",from todo"), "{shown:?}");
    assert!(
        shown[5].starts_with(",detail This can't be shown: "),
        "{shown:?}"
    );
}

#[test]
fn an_extension_draws_code_as_soon_as_it_is_complete() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    follower.set_painters(painters(1));
    chat.prompt("Go");
    let id = chat.say("Here:\n\n");
    let lines: String = (0..100)
        .map(|line| format!("day {line},{line}\n"))
        .collect();
    for part in ["```c", "sv x\n", &lines, "``"] {
        chat.more(&id, part);
        follower.update(&chat);
        assert_eq!(follower.see(), []);
    }
    let count = follower.show().len();
    assert!(count > 5);
    chat.more(&id, "`\nAnd");
    follower.update(&chat);
    // Until it's drawn, it's there as code.
    assert_eq!(follower.show().len(), count + 1);
    let orders = follower.see();
    assert_eq!(orders[0].code(), Some(("csv", lines.trim_end())));
    follower.draw(&orders[0], &drawing("a\nb"));
    let expected = [
        "=> Go",
        "#text Here:",
        ":from charts",
        ",view <a>",
        ",view <b>",
        ",text And",
        ":working",
    ];
    assert_eq!(follower.show(), expected);

    // While the reply goes on, all of this stays as it is.
    let before = follower.document.rows().to_vec();
    chat.more(&id, " so\n\n");
    follower.update(&chat);
    chat.more(&id, "on");
    follower.update(&chat);
    for (old, new) in before[..5].iter().zip(follower.document.rows()) {
        assert!(old.is_same(new));
    }
    assert_eq!(follower.show()[5..7], [",text And so", ":text on"]);

    // The user can see the code, too.
    follower.toggle(2);
    assert_eq!(follower.show()[2], ":from charts (as code)");
    assert_eq!(follower.show().len(), count + 3);
    follower.toggle(2);
    assert_eq!(
        follower.show()[2..5],
        [":from charts", ",view <a>", ",view <b>"]
    );
}

#[test]
fn code_stays_as_it_is_if_nobody_draws_it() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    follower.set_painters(painters(1));
    chat.prompt("Go");
    chat.say(&format!(
        "{TABLE}\n\n```rust\nfn main() {{}}\n```\n\n> ```csv\n> a\n> ```\n"
    ));
    chat.think(TABLE);
    chat.end(1_000);
    follower.update(&chat);
    let orders = follower.see();
    assert_eq!(orders.len(), 1);
    let before = follower.show();
    follower.drawn(&orders[0], Ok(Sheet::default()));
    assert_eq!(follower.show(), before);
    assert_eq!(follower.see(), []);
}

#[test]
fn code_in_a_list_is_drawn_there() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    follower.set_painters(painters(1));
    chat.prompt("Go");
    chat.say("1. One:\n   ```CSV\n   a\n   b\n   ```\n2. Two");
    chat.end(1_000);
    follower.update(&chat);
    assert_eq!(follower.see_and_draw(), 1);
    let expected = [
        "=> Go",
        "#text One:",
        ":  from charts",
        ",  view <a>",
        ",  view <b>",
        ",text Two",
    ];
    assert_eq!(follower.show()[..6], expected);
}

/// The old drawing is there until the new one is.
#[test]
fn a_new_version_draws_everything_again() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    follower.set_painters(painters(1));
    chat.prompt("Go");
    chat.say(TABLE);
    chat.end(1_000);
    follower.update(&chat);
    follower.see_and_draw();
    let first = follower.show();
    assert_eq!(
        first[1..4],
        ["#from charts", ",view <day,cost>", ",view <Mon,3>"]
    );

    follower.set_painters(painters(2));
    assert_eq!(follower.show(), first);
    let orders = follower.see();
    assert_eq!(orders.len(), 1);
    follower.draw(&orders[0], &drawing("new"));
    assert_eq!(follower.show()[1..3], ["#from charts", ",view <new>"]);
    assert_eq!(follower.see(), []);
    follower.set_painters(painters(2));
    assert_eq!(follower.see(), []);

    // Without the extension, it's code again.
    follower.set_painters(Some(Painters::new()));
    assert_eq!(follower.show()[1], "#code day,cost\nMon,3");
}

/// The old version can need longer than the new one, or something else happens in the meantime.
#[test]
fn an_answer_that_comes_too_late_changes_nothing() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    follower.set_painters(painters(1));
    chat.prompt("Go");
    chat.say(TABLE);
    chat.end(1_000);
    follower.update(&chat);
    let first = follower.see();
    follower.set_painters(painters(2));
    let second = follower.see();
    follower.set_painters(None);
    follower.set_painters(painters(2));
    let third = follower.see();
    assert_eq!((first.len(), second.len(), third.len()), (1, 1, 1));
    follower.draw(&second[0], &drawing("second"));
    assert_eq!(follower.show()[1], "#code day,cost\nMon,3");
    follower.draw(&third[0], &drawing("third"));
    follower.draw(&first[0], &drawing("first"));
    follower.draw(&third[0], &drawing("again"));
    assert_eq!(follower.show()[1..3], ["#from charts", ",view <third>"]);
    assert_eq!(follower.see(), []);
}

/// Whoever reads it would think that it's from the new one.
#[test]
fn a_drawing_never_has_the_name_of_another_extension() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    follower.set_painters(painters(1));
    chat.prompt("Go");
    chat.say(TABLE);
    chat.end(1_000);
    follower.update(&chat);
    follower.see_and_draw();
    assert_eq!(follower.show()[1], "#from charts");
    follower.set_painters(drawn_by("tables", 1));
    assert_eq!(follower.show()[1], "#code day,cost\nMon,3");
    let orders = follower.see();
    follower.draw(&orders[0], &drawing("new"));
    assert_eq!(follower.show()[1..3], ["#from tables", ",view <new>"]);
}

/// Its start can be far above the screen.
#[test]
fn a_new_version_draws_what_is_visible_of_a_long_drawing() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    follower.set_painters(painters(1));
    chat.prompt("Go");
    chat.say(TABLE);
    chat.end(1_000);
    follower.update(&chat);
    let paragraphs: String = (0..200).map(|number| format!("{number}\n\n")).collect();
    let long = json!({ "kind": "markdown", "value": paragraphs }).to_string();
    let orders = follower.see();
    follower.draw(&orders[0], &long);
    assert_eq!(follower.show().len(), 203);
    follower.set_painters(painters(2));
    assert_eq!(follower.document.see(100..110).len(), 1);
}

/// Otherwise, an update would take longer and longer while a model writes long code.
#[test]
fn only_the_end_of_long_code_is_made_again_while_it_is_written() {
    let lines: String = (0..1_000).map(|line| format!("{line}\n")).collect();
    let mut code = format!("Look:\n\n```csv\n{lines}");
    let mut text = Markdown::new(&code, false);
    let last = text.blocks().len() - 1;
    assert!(last > 20);
    assert_eq!(first_to_show(&text, last), last);
    // Now an extension can draw all of it.
    code.push_str("```\n");
    assert_eq!(text.update(&code, false), Some(last));
    assert_eq!(first_to_show(&text, last), 1);
    assert_eq!(first_to_show(&text, 0), 0);
    assert_eq!(first_to_show(&text, last + 1), last + 1);
}
/// A chart without a word is still code for whoever copies it.
#[test]
fn everything_includes_a_picture_at_the_end() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    follower.set_painters(painters(1));
    chat.prompt("Go");
    chat.say(TABLE);
    chat.end(1_000);
    follower.update(&chat);
    let orders = follower.see();
    follower.draw(&orders[0], &picture(10));
    let document = &follower.document;
    let all = Selection::all(document).unwrap().resolve(document).unwrap();
    assert_eq!(all.copy(document), format!("> Go\n\n{TABLE}"));
}

#[test]
fn nothing_of_extensions_is_there_if_the_user_wants_that() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    follower.set_painters(painters(1));
    chat.prompt("Go");
    chat.show("charts.costs", text("One"));
    chat.say(TABLE);
    chat.end(1_000);
    follower.update(&chat);
    assert_eq!(follower.see_and_draw(), 2);
    follower.set_painters(None);
    let expected = [
        "=> Go",
        "#> Done: Use charts.costs {\"days\":7} 200 ms",
        ":code day,cost\nMon,3",
        ":Done claude-opus-5.6, 1 s",
    ];
    assert_eq!(follower.show(), expected);
    assert_eq!(follower.see(), []);
    follower.toggle(1);
    assert_eq!(
        follower.show()[2..4],
        [
            ",  detail tool: charts.costs\ndays: 7",
            ",  detail For the agent",
        ]
    );
    follower.set_painters(painters(1));
    assert_eq!(follower.see_and_draw(), 2);
}

/// An extension would have to do something for that.
#[test]
fn whoever_may_only_watch_lets_nobody_draw() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    follower.set_painters(painters(1));
    let changes = follower.document.set_view_only(true);
    follower.apply(changes);
    for _ in 0..2 {
        chat.prompt("Go");
        chat.show("charts.costs", text("One"));
        chat.say(TABLE);
        chat.end(1_000);
    }
    follower.update(&chat);
    // What the user sees of a tool is there already.
    let orders = follower.see();
    assert!(matches!(&orders[..], [order] if order.code().is_none()));
    let changes = follower.document.set_view_only(false);
    follower.apply(changes);
    assert_eq!(follower.see_and_draw(), 1);
    // It stays there when that changes.
    let drawn = follower.show();
    let changes = follower.document.set_view_only(true);
    follower.apply(changes);
    assert_eq!(follower.show(), drawn);
}

#[test]
fn copying_gives_what_the_model_has_written() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    follower.set_painters(painters(1));
    chat.prompt("Go");
    let written = format!("Before\n\n{TABLE}\n\nAfter");
    chat.say(&written);
    chat.end(1_000);
    follower.update(&chat);
    let all = |document: &Document| {
        let selected = Selection::all(document).unwrap().resolve(document);
        selected.unwrap().copy(document)
    };
    let expected = all(&follower.document);
    assert_eq!(expected, format!("> Go\n\n{written}"));
    follower.see_and_draw();
    assert_eq!(all(&follower.document), expected);

    // A part of the drawing is that part.
    let select = |document: &Document, from: usize, to: usize, end: usize| {
        let rows = document.rows();
        let start = Chosen::new(&rows[from], 1);
        let mut selection = Selection::new(document, start, Unit::Character).unwrap();
        selection.extend(Chosen::new(&rows[to], end));
        selection.resolve(document).unwrap().copy(document)
    };
    let document = &follower.document;
    assert_eq!(select(document, 3, 3, 4), "day");
    assert_eq!(select(document, 3, 4, 4), "day,cost>\n<Mon");
    assert_eq!(select(document, 3, 5, 2), format!("{TABLE}\n\nAf"));
    assert_eq!(select(document, 1, 3, 2), format!("efore\n\n{TABLE}"));
    follower.toggle(2);
    assert_eq!(all(&follower.document), expected);
}

/// A picture with this many pixels on each side, and 4 bytes for each of them.
fn picture(side: u32) -> String {
    use base64::{Engine, prelude::BASE64_STANDARD};
    let pixels = image::RgbImage::from_pixel(side, side, image::Rgb([1, 0, 0]));
    let mut content = std::io::Cursor::new(Vec::new());
    pixels
        .write_to(&mut content, image::ImageFormat::Png)
        .unwrap();
    let data = BASE64_STANDARD.encode(content.into_inner());
    json!({ "kind": "image", "data": data, "type": "image/png", "label": "A picture" }).to_string()
}

#[test]
fn many_large_pictures_dont_need_all_of_the_memory() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    follower.set_painters(painters(1));
    for turn in 0..60 {
        chat.prompt("Go");
        chat.say(&format!("```csv\n{turn}\n```"));
        chat.end(1_000);
    }
    follower.update(&chat);
    // Each has 4 MB.
    let code = Subject::Code {
        language: "csv".into(),
        code: String::new(),
    };
    let sheet = make(&code, &picture(1_000)).unwrap();
    let look = |follower: &mut Follower, row: usize| {
        for order in follower.document.see(row..row + 3) {
            follower.drawn(&order, Ok(sheet.clone()));
        }
    };
    let drawn = |follower: &Follower| {
        let shown = follower.show();
        shown
            .iter()
            .filter(|row| row.contains("from charts"))
            .count()
    };
    let last = follower.document.rows().len() - 3;
    look(&mut follower, last);
    let seen = drawn(&follower);
    assert!((3..12).contains(&seen), "{seen}");
    let mut row = last;
    while row > 0 {
        row = row.saturating_sub(3);
        look(&mut follower, row);
        assert!(drawn(&follower) <= 20);
    }
    // Those that are on the screen are always there.
    assert!(follower.show()[1].contains("from charts"));

    // It doesn't matter whether they're in one reply.
    chat.prompt("Go");
    let codes = (100..160).map(|number| format!("```csv\n{number}\n```\n\n"));
    chat.say(&codes.collect::<String>());
    chat.end(1_000);
    follower.update(&chat);
    let mut row = follower.document.rows().len();
    while row > 180 {
        row -= 3;
        look(&mut follower, row);
    }
    assert!(drawn(&follower) <= 30, "{}", drawn(&follower));
}

#[test]
fn a_position_in_a_drawing_is_right() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    follower.set_painters(painters(1));
    chat.prompt("Go");
    chat.say(&format!("Before\n\n{TABLE}\n\nAfter"));
    chat.show("charts.costs", text("One"));
    chat.end(1_000);
    follower.update(&chat);
    let code = follower.document.position(2, 0.5).unwrap();
    follower.see_and_draw();
    let rows = follower.document.rows().len();
    for row in 0..rows {
        let position = follower.document.position(row, 0.25).unwrap();
        assert_eq!(
            follower.document.find_position(&position),
            Some((row, 0.25))
        );
        // It can be saved, and one without a drawing looks as it did before there were any.
        let saved = serde_json::to_string(&position).unwrap();
        assert_eq!(saved.contains("drawn"), (2..5).contains(&row), "{saved}");
        assert_eq!(serde_json::from_str::<Position>(&saved).unwrap(), position);
    }
    // At first, it's only code after a restart.
    assert_eq!(follower.document.find_position(&code), Some((2, 0.0)));
    let drawn = follower.document.position(4, 0.25).unwrap();
    let mut new = Follower::new();
    new.update(&chat);
    assert_eq!(new.document.find_position(&drawn), Some((2, 0.0)));

    // Both are there if the user wants to see the code.
    follower.toggle(2);
    assert_eq!(
        follower.show()[2..4],
        [":from charts (as code)", ":code day,cost\nMon,3"]
    );
    for row in [2, 3] {
        let position = follower.document.position(row, 0.25).unwrap();
        assert_eq!(
            follower.document.find_position(&position),
            Some((row, 0.25))
        );
    }
}

/// What an extension or the host sends for a subject. Not all of it can be drawn. A drawing of code
/// says who has made it.
fn answer(
    subject: &Subject,
    painter: Option<&Painter>,
    random: &mut Random,
) -> Result<Sheet, String> {
    match (subject, painter) {
        (Subject::Code { code, .. }, Some(painter)) => match random.below(4) {
            0 => Ok(Sheet::default()),
            1 => Err("Broken".into()),
            _ => {
                let who = format!("{} {}", painter.extension, painter.version);
                make(subject, &drawing(&format!("{who}\n{code}")))
            }
        },
        (Subject::Details(json), _) => make(subject, json),
        _ => {
            let details = json!({ "extension": "charts", "view": any_view(random) });
            make(subject, &details.to_string())
        }
    }
}

/// Every frame starts with the name of its extension, and nothing gets into it from outside.
fn check_frames(document: &Document) {
    let mut open: Option<Key> = None;
    let mut extension = "";
    for (index, row) in document.rows().iter().enumerate() {
        let is_head = matches!(&*row.content, Content::Drawn(_));
        let Frame::Extension { is_last } = row.frame else {
            assert!(open.is_none() && !is_head, "{:?}", show(document));
            continue;
        };
        match (open, &*row.content) {
            (None, Content::Drawn(drawn)) => extension = &drawn.extension,
            (Some(before), _) if !is_head => {
                assert_eq!((before.turn, before.part), (row.key.turn, row.key.part));
            }
            _ => panic!("{:?}", show(document)),
        }
        let is_code = matches!(row.subject.as_deref(), Some(Subject::Code { .. }));
        if is_code && is_head && !is_last {
            let first = show_row(&document.rows()[index + 1]);
            assert!(
                first.contains(&format!("<{extension} ")),
                "{extension}: {first}"
            );
        }
        open = (!is_last).then_some(row.key);
    }
    assert!(open.is_none());
}

/// Who has drawn something, and what.
type Drawn = (Option<Painters>, Result<Sheet, String>);

/// What somebody sees who comes now, and knows the same drawings.
fn show_new(
    chat: &Chat,
    painters: &Option<Painters>,
    is_view_only: bool,
    arrived: &HashMap<Arc<Subject>, Drawn>,
) -> Vec<String> {
    let mut document = Document::default();
    for (subject, (painters, made)) in arrived {
        document.set_painters(painters.clone());
        let order = document.around.drawings.ask(subject).unwrap();
        document.drawn(&order, made.clone());
    }
    document.set_painters(painters.clone());
    document.set_view_only(is_view_only);
    document.update(&chat.state);
    show(&document)
}

#[test]
fn drawings_can_come_and_go_at_any_time() {
    let mut random = Random(23);
    let (mut results, mut codes, mut late) = (0, 0, 0);
    let all = [
        None,
        Some(Painters::new()),
        painters(1),
        painters(1),
        painters(2),
        drawn_by("tables", 1),
    ];
    for round in 0..80 {
        let has_clicks = round % 2 == 0;
        let mut is_view_only = false;
        let mut chat = Chat::default();
        let mut follower = Follower::new();
        let mut talk = Talk::default();
        // Who could draw when it was ordered.
        let mut coming: Vec<(Order, Option<Painters>)> = Vec::new();
        let mut newest: HashMap<Arc<Subject>, Order> = HashMap::new();
        let mut arrived = HashMap::new();
        for _ in 0..120 {
            match random.below(12) {
                0..6 => {
                    talk.go_on(&mut chat, &mut random);
                    follower.update(&chat);
                }
                6..8 => {
                    let rows = follower.document.rows().len();
                    let start = random.below(rows + 1);
                    for order in follower.document.see(start..start + 5) {
                        newest.insert(order.subject.clone(), order.clone());
                        coming.push((order, follower.painters.clone()));
                    }
                }
                8..10 if !coming.is_empty() => {
                    let (order, painters) = coming.swap_remove(random.below(coming.len()));
                    let painter = painters.as_ref().and_then(|all| all.get("csv"));
                    let made = answer(&order.subject, painter, &mut random);
                    if newest.get(&order.subject) == Some(&order) {
                        newest.remove(&order.subject);
                        match order.code() {
                            Some(_) => codes += 1,
                            None => results += 1,
                        }
                        arrived.insert(order.subject.clone(), (painters, made.clone()));
                    } else {
                        late += 1;
                    }
                    follower.drawn(&order, made);
                }
                10 => {
                    follower.set_painters(all[random.below(all.len())].clone());
                    if follower.painters.is_none() {
                        arrived.clear();
                        newest.clear();
                    }
                }
                11 if has_clicks => {
                    let rows = follower.document.rows().iter();
                    let rows = rows.filter(|row| spots(&row.content).contains(&Spot::Toggle));
                    let keys: Vec<Key> = rows.map(|row| row.key).collect();
                    if !keys.is_empty() {
                        let changes = follower.document.toggle(keys[random.below(keys.len())]);
                        follower.apply(changes);
                    }
                }
                _ => {
                    is_view_only = random.below(2) == 0;
                    let changes = follower.document.set_view_only(is_view_only);
                    follower.apply(changes);
                }
            }
            check_frames(&follower.document);
            let is_wanted_code = |row: &Row| {
                row.is_wanted && matches!(row.subject.as_deref(), Some(Subject::Code { .. }))
            };
            assert!(!is_view_only || !follower.document.rows().iter().any(is_wanted_code));
            if !has_clicks {
                let new = show_new(&chat, &follower.painters, is_view_only, &arrived);
                assert_eq!(follower.show(), new);
            }
        }
    }
    println!("{results} results, {codes} blocks of code, {late} too late");
    assert!(results > 50 && codes > 50 && late > 10);
}
