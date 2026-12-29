//! Images on the screen: where they are, when they're loaded, and what's there instead.

use image::ImageFormat;

use super::*;
use crate::{
    gallery::Order,
    pixels::samples::encoded,
    view::album::{Album, MOST_MEMORY},
};

/// What the host sends for an image of this size.
pub fn content(width: u32, height: u32) -> ResourceReadResult {
    answer(encoded(width, height, ImageFormat::Png))
}

pub fn damaged() -> ResourceReadResult {
    answer("iVBORw0KGgo=".into())
}

fn answer(data: String) -> ResourceReadResult {
    ResourceReadResult {
        data,
        encoding: ContentEncoding::Base64,
        content_type: Some("image/png".into()),
        size: None,
    }
}

/// The images that the transcript wants. There's nothing else that it wants.
#[track_caller]
fn orders(user: &mut User) -> Vec<Order> {
    let orders = user.wants().into_iter().map(|want| match want {
        Want::Image(order) => order,
        want => panic!("{want:?}"),
    });
    orders.collect()
}

fn answer_order(user: &mut User, order: &Order, result: Result<ResourceReadResult, String>) {
    user.update(|transcript, cx| transcript.image_loaded(order, result, cx));
}

/// Sends everything that's wanted, until there's nothing more. Returns the addresses in that order.
fn send_all(user: &mut User) -> Vec<String> {
    let mut sent = Vec::new();
    loop {
        let orders = orders(user);
        if orders.is_empty() {
            return sent;
        }
        assert!(orders.len() <= 4, "{orders:?}");
        for order in orders {
            sent.push(order.read.uri.clone());
            answer_order(user, &order, Ok(content(400, 300)));
        }
    }
}

fn send_prompt(chat: &mut Chat, text: &str, images: &[(&str, Option<(u32, u32)>)]) {
    let images = images.iter().map(|(name, size)| {
        let size = size.map(|(width, height)| json!({ "width": width, "height": height }));
        json!({
            "type": "resource",
            "label": name,
            "uri": format!("x:/{name}"),
            "contentType": "image/png",
            "_meta": { "sepulkit": size },
        })
    });
    chat.start(json!({
        "text": text,
        "origin": { "kind": "user" },
        "attachments": images.collect::<Vec<_>>(),
    }));
}

#[gpui::test]
fn nothing_moves_when_an_image_arrives(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        let known = Some((800, 600));
        send_prompt(chat, "See [a.png]", &[("a.png", known), ("b.png", None)]);
        chat.say("Below");
        chat.end(10);
    });
    let look = |user: &mut User| {
        let images = ["image 0", "image 1"].map(|name| user.button(name).unwrap());
        (images, user.place("Below"))
    };
    let before = look(&mut user);
    let [first, second] = before.0;
    // They're next to each other, and inside of what the user has written.
    assert_eq!(first.size, size(px(320.0), px(240.0)));
    assert_eq!(second.size, size(px(360.0), px(240.0)));
    assert_eq!(first.top(), second.top());
    let both = orders(&mut user);
    assert_eq!(
        both.iter().map(|it| &*it.read.uri).collect::<Vec<_>>(),
        ["x:/a.png", "x:/b.png"]
    );
    for order in &both {
        answer_order(&mut user, order, Ok(content(1_000, 100)));
        assert_eq!(look(&mut user), before);
    }
    assert_eq!(orders(&mut user), []);
    // Nobody has to draw anything as long as nothing happens.
    assert_eq!(user.count_pictures(3), 0);
}

#[gpui::test]
fn an_answer_shows_its_images(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Draw");
        chat.say("Above\n![Cat](cat.png)\nBetween\n\n- One\n\n  ![Dog](dog.png)\n\nBelow");
    });
    let line = user.place("Between").y - user.place("Above").y;
    let find = |chat: &mut Chat| {
        chat.find_image("cat.png", "x:/cat", Some((90, 60)));
        chat.find_image("dog.png", "x:/dog", Some((30, 30)));
        chat.end(10);
    };
    user.change(find);
    // Two rows have an image with this number, and the last one is drawn last.
    let [above, between, one, below] =
        ["Above", "Between", "One", "Below"].map(|text| user.place(text));
    let dog = user.button("image 0").unwrap();
    assert_eq!(dog.size, size(px(30.0), px(30.0)));
    assert!(one.y < dog.top() && dog.bottom() < below.y);
    // It's a part of the item.
    assert!(above.x < dog.left() && dog.left() <= one.x + px(1.0));
    // The image has taken the place of the line with its name.
    let space = between.y - above.y - line;
    assert!(
        px(60.0) - line / 2.0 < space && space < px(90.0),
        "{space:?}"
    );
    assert_eq!(send_all(&mut user), ["x:/cat", "x:/dog"]);
    assert_eq!(user.place("Below"), below);

    // With the keyboard, nobody gets to a link that isn't visible.
    user.keys("home tab");
    user.wait(100);
    assert_eq!(user.current().map(|(_, spot)| spot), Some(Spot::Image(0)));
    user.keys("enter");
    assert_eq!(look(&mut user), (vec!["Cat".into(), "Dog".into()], 0));
}

#[gpui::test]
fn only_what_somebody_is_about_to_see_is_loaded(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        for turn in 0..300 {
            let name = format!("{turn}.png");
            send_prompt(chat, "Look", &[(&*name, Some((800, 600)))]);
            chat.say(&"A line.\n".repeat(5));
            chat.end(10);
        }
    });
    let sent = send_all(&mut user);
    assert!(sent.contains(&"x:/299.png".to_owned()), "{sent:?}");
    assert!((2..6).contains(&sent.len()), "{sent:?}");
    // Those above are there when the user gets to them.
    user.scroll(-600.0);
    assert_eq!(send_all(&mut user), Vec::<String>::new());
    user.scroll(-1_200.0);
    let next = send_all(&mut user);
    assert!(
        (1..4).contains(&next.len()) && !sent.contains(&next[0]),
        "{next:?}"
    );
    user.keys("home");
    assert!(send_all(&mut user).contains(&"x:/0.png".to_owned()));
    for _ in 0..200 {
        user.scroll(500.0);
        send_all(&mut user);
        let memory = user.cx.update(|_, cx| cx.global::<Album>().memory());
        assert!(memory <= MOST_MEMORY, "{memory}");
    }
}

/// What the agent has only looked at doesn't push the conversation out of the window.
#[gpui::test]
fn a_hundred_images_need_one_line(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        chat.prompt("Go");
        for number in 0..100 {
            chat.look_at(&format!("{number}.png"), &format!("x:/{number}"));
        }
        chat.say("Below");
        chat.end(10);
    });
    // The window was larger for a moment.
    assert!(send_all(&mut user).len() <= 6);
    let hidden = user.button("96 more").unwrap();
    assert!(user.button("image 95").is_none() && user.button("image 96").is_some());
    let last = user.button("image 99").unwrap();
    assert_eq!(hidden.top(), last.top());
    assert!(user.place("Below").y - last.top() < px(150.0));

    // While the agent goes on, only what's new is loaded.
    user.change(|chat| {
        chat.prompt("Again");
        for number in 100..102 {
            chat.look_at(&format!("{number}.png"), &format!("x:/{number}"));
        }
    });
    assert_eq!(send_all(&mut user), ["x:/100", "x:/101"]);
    user.change(|chat| drop(chat.look_at("102.png", "x:/102")));
    assert_eq!(send_all(&mut user), ["x:/102"]);
}

#[gpui::test]
fn an_image_that_is_missing_says_so_in_its_place(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        send_prompt(chat, "Look", &[("a.png", None), ("b.png", Some((20, 20)))]);
        chat.say(&"A line.\n\n".repeat(200));
        chat.end(10);
    });
    user.keys("home");
    let both = orders(&mut user);
    let place = user.button("image 0");
    answer_order(&mut user, &both[0], Err("It's gone.".into()));
    assert_eq!(user.button("image 0"), place);
    assert!(user.button("a.png: It's gone.").is_some());
    // There's no space for words, so it's only a sign.
    answer_order(&mut user, &both[1], Ok(damaged()));
    assert!(user.button("b.png: This picture is damaged.").is_none());
    assert_eq!(orders(&mut user), []);

    // The host was away for a while. What's damaged stays like that.
    user.keys("end");
    assert_eq!(orders(&mut user), []);
    user.keys("home");
    assert_eq!(orders(&mut user), both[..1]);
    answer_order(&mut user, &both[0], Err("Lost".into()));
    user.update(Transcript::try_images_again);
    assert_eq!(orders(&mut user), both[..1]);
    answer_order(&mut user, &both[0], Ok(content(40, 30)));
    assert!(user.button("a.png: Lost").is_none());
}

/// A closed conversation needs no memory.
#[gpui::test]
fn images_go_with_their_conversation(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        send_prompt(chat, "Look", &[("a.png", None)]);
        chat.say(&"A line.\n\n".repeat(200));
        chat.end(10);
    });
    user.keys("home");
    send_all(&mut user);
    let memory = |user: &mut User| user.cx.update(|_, cx| cx.global::<Album>().memory());
    assert_eq!(memory(&mut user), 400 * 300 * 4);
    let position = user.position().unwrap();
    user.restart(1, &position);
    assert_eq!(memory(&mut user), 0);
}

#[track_caller]
fn look(user: &mut User) -> (Vec<String>, usize) {
    match &user.wants()[..] {
        [Want::Look(look)] => {
            let names = look.images.iter().map(|image| image.name.clone());
            (names.collect(), look.at)
        }
        wants => panic!("{wants:?}"),
    }
}

#[gpui::test]
fn a_click_shows_an_image_large(cx: &mut TestAppContext) {
    let mut user = User::new(cx, |chat| {
        let known = Some((90, 60));
        let images = [("a.png", known), ("b.png", known), ("c.png", known)];
        send_prompt(chat, "See [a.png]\nand [b.png]\n\nBye", &images);
        for number in 0..20 {
            chat.look_at(&format!("{number}.png"), &format!("x:/{number}"));
        }
    });
    send_all(&mut user);
    // The other images of the prompt come with it. Three rows have an image with this number here,
    // and the last one is drawn last.
    let prompt = ["a.png", "b.png", "c.png"].map(str::to_owned).to_vec();
    let place = user.middle("image 0");
    user.click(place);
    assert_eq!(look(&mut user), (prompt.clone(), 2));
    // It isn't the start of a selection.
    assert_eq!(user.selected(), None);

    // The last one before those that are visible.
    user.press("16 more");
    let (names, at) = look(&mut user);
    assert_eq!((names.len(), at), (20, 15));
    user.press("image 17");
    assert_eq!(look(&mut user).1, 17);

    // The keyboard gets to each large image, but only once to all of the small ones.
    user.keys("home");
    let mut seen = Vec::new();
    for _ in 0..5 {
        user.keys("tab");
        user.wait(100);
        user.keys("enter");
        if user
            .current()
            .is_some_and(|(_, spot)| matches!(spot, Spot::Image(_)))
        {
            seen.push(look(&mut user));
        }
    }
    let ats: Vec<(usize, usize)> = seen.iter().map(|(names, at)| (names.len(), *at)).collect();
    assert_eq!(ats, [(3, 0), (3, 1), (3, 2), (20, 19)]);
    // It stays with the newest one.
    user.change(|chat| drop(chat.look_at("20.png", "x:/20")));
    assert_eq!(user.current().map(|(_, spot)| spot), Some(Spot::Image(20)));
}
