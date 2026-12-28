use super::*;
use crate::drawings::{Draw, Painter, Painters};

fn set_painters(user: &mut User) {
    let painter = Painter {
        extension: "charts".into(),
        version: 1,
    };
    let painters = Painters::from([("csv".to_owned(), painter)]);
    user.update(|transcript, cx| transcript.set_painters(Some(painters), cx));
}

/// What the transcript wants an extension to draw.
#[track_caller]
fn draw(user: &mut User) -> Draw {
    match &user.wants()[..] {
        [Want::Draw(draw)] => draw.clone(),
        wants => panic!("{wants:?}"),
    }
}

fn answer(user: &mut User, tree: &serde_json::Value) {
    let draw = draw(user);
    let tree = Some(tree.to_string());
    user.update(|transcript, cx| transcript.drawn(&draw, tree, cx));
}

const CODE: &str = "day,cost\nMon,3";

#[gpui::test]
fn code_is_there_until_it_is_drawn(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.say(&format!("Costs:\n\n```csv\n{CODE}\n```\n\nThat's it."));
        chat.end(10);
    });
    user.wait(100);
    assert_eq!(user.wants(), []);
    set_painters(&mut user);
    let place = user.place("day,cost");
    let expected = Draw {
        language: "csv".into(),
        code: CODE.into(),
    };
    assert_eq!(draw(&mut user), expected);
    user.scroll(-10.0);
    user.around(|_| {});
    assert_eq!(user.wants(), []);

    let tree = json!({ "kind": "column", "children": [
        { "kind": "text", "value": "Monday: 3" },
        { "kind": "link", "label": "More", "url": "https://example.com/costs" },
        { "kind": "button", "id": "allow", "label": "Allow" },
        { "kind": "input", "id": "name", "label": "Your password" },
    ] });
    let tree = Some(tree.to_string());
    user.update(|transcript, cx| transcript.drawn(&expected, tree, cx));
    assert_eq!(user.find("day,cost"), None);
    // The frame says whose it is, and is wider than what's in it.
    assert!(user.place("Monday").y > place.y);

    // Nothing in there can be pressed, but links can be opened.
    for label in ["Allow", "Your password"] {
        let label = user.place(label);
        user.click(label);
        assert_eq!(user.wants(), []);
    }
    let link = user.place("More");
    user.click(link);
    let target = Target::Address("https://example.com/costs".into());
    assert_eq!(user.wants(), [Want::Open(target.clone())]);
    user.keys("home tab");
    let spots = |user: &mut User, count: usize| {
        let mut spots = Vec::new();
        for _ in 0..count {
            spots.extend(user.current().map(|(_, spot)| spot));
            user.keys("tab");
        }
        spots
    };
    assert_eq!(spots(&mut user, 2), [Spot::Toggle, Spot::Link(0)]);

    // The code is only a click away, and so is a copy of it.
    let place = user.middle("Toggle");
    user.cx.simulate_mouse_move(place, None, Modifiers::none());
    user.press("copy");
    let item = user.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(item.as_deref(), Some(CODE));
    user.press("Toggle");
    assert_eq!(user.find("Monday"), None);
    assert!(user.find("day,cost").is_some());
    user.press("Toggle");
    assert!(user.find("Monday").is_some());
    assert_eq!(user.wants(), []);
}

/// If the extension fails or doesn't want to draw it, the code stays.
#[gpui::test]
fn code_stays_if_an_extension_fails(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.say("```csv\none\n```");
        chat.end(10);
    });
    set_painters(&mut user);
    let first = draw(&mut user);
    user.update(|transcript, cx| transcript.failed(&Want::Draw(first), "Lost".into(), cx));
    assert!(user.find("one").is_some());
    user.change(|chat| {
        chat.prompt("Again");
        chat.say("```csv\ntwo\n```\n");
    });
    let second = draw(&mut user);
    user.update(|transcript, cx| transcript.drawn(&second, None, cx));
    assert!(user.find("two").is_some());
    user.change(|chat| {
        chat.say("```csv\nthree\n```\n");
    });
    let third = draw(&mut user);
    let broken = Some("{ \"kind\": 5 }".into());
    user.update(|transcript, cx| transcript.drawn(&third, broken, cx));
    assert!(user.find("three").is_some());
    user.around(|_| {});
    assert_eq!(user.wants(), []);
}

/// A long session can have hundreds of charts.
#[gpui::test]
fn only_what_somebody_sees_is_loaded(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        for turn in 0..50 {
            chat.prompt(&format!("Prompt {turn}"));
            chat.show_large("charts.costs", &format!("x:/{turn}"));
            chat.say(&"A line.\n".repeat(20));
            chat.end(10);
        }
    });
    let read = |user: &mut User| -> Vec<String> {
        let mut read = Vec::new();
        for want in user.wants() {
            let Want::Read(it) = &want else {
                panic!("{want:?}");
            };
            read.push(it.uri.clone());
            let view = json!({ "kind": "text", "value": format!("From {}", it.uri) });
            let result = ResourceReadResult {
                data: json!({ "extension": "charts", "view": view }).to_string(),
                encoding: ContentEncoding::Utf8,
                content_type: None,
                size: None,
            };
            user.update(|transcript, cx| transcript.loaded(it, Ok(result), cx));
        }
        read
    };
    let first = read(&mut user);
    assert!((1..8).contains(&first.len()), "{first:?}");
    assert!(first.contains(&"x:/49".to_owned()));
    assert_eq!(read(&mut user), Vec::<String>::new());
    // What comes in above the view moves nothing.
    user.scroll(-4_000.0);
    let place = |user: &mut User| {
        let transcript = user.transcript.clone();
        user.cx.update(|_, cx| {
            let transcript = transcript.read(cx);
            let first = transcript.scroll.placed()[0];
            (transcript.document.rows()[first.index].key, first.top)
        })
    };
    let before = place(&mut user);
    let next = read(&mut user);
    assert!(!next.is_empty() && next.iter().all(|uri| !first.contains(uri)));
    assert_eq!(place(&mut user), before);
    user.keys("home");
    assert!(read(&mut user).contains(&"x:/0".to_owned()));
    assert!(user.find("From x:/0").is_some());
}

/// The buttons aren't where the user has seen them.
#[gpui::test]
fn a_question_waits_again_when_a_drawing_moves_it(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.say("```csv\none\n```\n");
        ask(chat);
    });
    set_painters(&mut user);
    user.wait(1_000);
    let draw = draw(&mut user);
    let lines = vec![json!({ "kind": "text", "value": "A line" }); 6];
    let tree = json!({ "kind": "column", "children": lines }).to_string();
    user.update(|transcript, cx| transcript.drawn(&draw, Some(tree), cx));
    assert!(!user.can_approve());
    user.wait(1_000);
    assert!(user.can_approve());
}

/// Whatever an extension draws, it takes no time as long as nothing happens.
#[gpui::test]
fn a_drawing_needs_no_pictures_of_the_window(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        chat.say("```csv\none\n```\n");
        chat.end(10);
    });
    set_painters(&mut user);
    let shapes = json!([{ "kind": "circle", "x": 9, "y": 9, "radius": 9, "fill": "accent" }]);
    let tree = json!({ "kind": "drawing", "width": 300, "height": 100, "label": "A chart",
                       "shapes": shapes });
    answer(&mut user, &tree);
    assert_eq!(user.count_pictures(5), 0);
}
