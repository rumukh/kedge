use super::*;
use crate::{
    drawings::{Draw, Painters, Subject, make},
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
    fn see(&mut self) -> Vec<Arc<Subject>> {
        let subjects = self.document.see(0..self.document.rows().len());
        assert_eq!(self.document.see(0..self.document.rows().len()), []);
        subjects
    }

    /// The same, and draws it.
    fn see_and_draw(&mut self) -> usize {
        let subjects = self.see();
        for subject in &subjects {
            let json = match &**subject {
                Subject::Code(draw) => drawing(&draw.code),
                Subject::Details(json) => json.clone(),
                Subject::Far(read) => {
                    let view = json!({ "kind": "text", "value": read.uri });
                    json!({ "extension": "charts", "view": view }).to_string()
                }
            };
            let changes = self.document.drawn(subject, make(subject, &json));
            self.apply(changes);
        }
        subjects.len()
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
    let subjects = follower.see();
    let Subject::Far(read) = &*subjects[0] else {
        panic!("{subjects:?}");
    };
    assert_eq!(
        (&*read.uri, read.position, read.length),
        ("x:/1", None, None)
    );

    // It can fail, and then it's tried again when somebody opens it again.
    let changes = follower.document.drawn(&subjects[0], Err("Lost".into()));
    follower.apply(changes);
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
    let subjects = follower.see();
    let draw = Draw {
        language: "csv".into(),
        code: lines.trim_end().into(),
    };
    assert_eq!(*subjects[0], Subject::Code(draw));
    let changes = follower
        .document
        .drawn(&subjects[0], make(&subjects[0], &drawing("a\nb")));
    follower.apply(changes);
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
    let subjects = follower.see();
    assert_eq!(subjects.len(), 1);
    let before = follower.show();
    let changes = follower.document.drawn(
        &subjects[0],
        make(&subjects[0], "{}").or(Ok(Default::default())),
    );
    follower.apply(changes);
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
    let subjects = follower.see();
    assert_eq!(subjects.len(), 1);
    let changes = follower
        .document
        .drawn(&subjects[0], make(&subjects[0], &drawing("new")));
    follower.apply(changes);
    assert_eq!(follower.show()[1..3], ["#from charts", ",view <new>"]);
    assert_eq!(follower.see(), []);
    follower.set_painters(painters(2));
    assert_eq!(follower.see(), []);

    // An answer of the old version may come after the new one is there.
    follower.set_painters(painters(3));
    let subjects = follower.see();
    follower.set_painters(painters(4));
    assert_eq!(follower.see(), []);
    let changes = follower
        .document
        .drawn(&subjects[0], make(&subjects[0], &drawing("three")));
    follower.apply(changes);
    assert_eq!(follower.see().len(), 1);

    // Without the extension, it's code again.
    follower.set_painters(Some(Painters::new()));
    assert_eq!(follower.show()[1], "#code day,cost\nMon,3");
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
    let subjects = follower.see();
    assert!(matches!(&subjects[..], [subject] if matches!(&**subject, Subject::Details(_))));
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
    let code = Subject::Code(Draw {
        language: "csv".into(),
        code: String::new(),
    });
    let sheet = make(&code, &picture(1_000)).unwrap();
    let look = |follower: &mut Follower, row: usize| {
        for subject in follower.document.see(row..row + 3) {
            let changes = follower.document.drawn(&subject, Ok(sheet.clone()));
            follower.apply(changes);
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

/// What an extension or the host sends for a subject. Not all of it can be drawn.
fn answer(subject: &Subject, random: &mut Random) -> Result<Sheet, String> {
    match subject {
        Subject::Details(json) => make(subject, json),
        Subject::Far(_) => {
            let details = json!({ "extension": "charts", "view": any_view(random) });
            make(subject, &details.to_string())
        }
        Subject::Code(draw) => match random.below(3) {
            0 => Ok(Sheet::default()),
            _ => make(subject, &drawing(&draw.code)),
        },
    }
}

/// Every frame starts with the name of its extension, and nothing gets into it from outside.
fn check_frames(document: &Document) {
    let mut open: Option<Key> = None;
    for row in document.rows() {
        let is_head = matches!(&*row.content, Content::Drawn(_));
        let Frame::Extension { is_last } = row.frame else {
            assert!(open.is_none() && !is_head, "{:?}", show(document));
            continue;
        };
        match open {
            None => assert!(is_head, "{:?}", show(document)),
            Some(before) => {
                assert!(!is_head);
                assert_eq!((before.turn, before.part), (row.key.turn, row.key.part));
            }
        }
        open = (!is_last).then_some(row.key);
    }
    assert!(open.is_none());
}

/// What somebody sees who comes now, and knows the same drawings.
fn show_new(
    chat: &Chat,
    painters_now: &Option<Painters>,
    is_view_only: bool,
    arrived: &HashMap<Arc<Subject>, Result<Sheet, String>>,
) -> Vec<String> {
    let mut document = Document::default();
    document.set_painters(painters(1));
    for (subject, made) in arrived {
        document.around.drawings.ask(subject);
        document.drawn(subject, made.clone());
    }
    document.set_painters(painters_now.clone());
    document.set_view_only(is_view_only);
    document.update(&chat.state);
    show(&document)
}

#[test]
fn drawings_can_come_and_go_at_any_time() {
    let mut random = Random(23);
    let (mut results, mut codes) = (0, 0);
    for round in 0..60 {
        let has_clicks = round % 2 == 0;
        let mut is_view_only = false;
        let mut chat = Chat::default();
        let mut follower = Follower::new();
        let mut talk = Talk::default();
        let mut coming: Vec<Arc<Subject>> = Vec::new();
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
                    coming.extend(follower.document.see(start..start + 5));
                }
                8..10 if !coming.is_empty() => {
                    let subject = coming.swap_remove(random.below(coming.len()));
                    match *subject {
                        Subject::Code(_) => codes += 1,
                        _ => results += 1,
                    }
                    let made = answer(&subject, &mut random);
                    if follower.document.waits_for(&subject) {
                        arrived.insert(subject.clone(), made.clone());
                    }
                    let changes = follower.document.drawn(&subject, made);
                    follower.apply(changes);
                }
                10 => {
                    let all = [None, painters(1), painters(1), Some(Painters::new())];
                    follower.set_painters(all[random.below(4)].clone());
                    if follower.painters.is_none() {
                        arrived.clear();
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
            let is_code = |row: &Row| matches!(row.wants.as_deref(), Some(Subject::Code(_)));
            assert!(!is_view_only || !follower.document.rows().iter().any(is_code));
            if !has_clicks {
                let new = show_new(&chat, &follower.painters, is_view_only, &arrived);
                assert_eq!(follower.show(), new);
            }
        }
    }
    println!("{results} results, {codes} blocks of code");
    assert!(results > 50 && codes > 50);
}
