//! Images that the user has sent, and those that calls have returned.

use serde_json::Value;

use super::*;
use crate::gallery::{Kind, Source};

/// The first turn, if this has started it.
fn prompt(text: &str, attachments: &[Value], chips: &[Value]) -> Document {
    let mut chat = Chat::default();
    chat.start(json!({
        "text": text,
        "origin": { "kind": "user" },
        "attachments": attachments,
        "_meta": { "sepulkit": { "chips": chips } },
    }));
    chat.end(1_000);
    Document::new(&chat.state)
}

fn attached(name: &str, blob: &str) -> Value {
    json!({
        "type": "resource",
        "label": name,
        "uri": format!("x-sepulkit-content:/blob/{blob}"),
        "contentType": "image/png",
        "displayKind": "image",
    })
}

/// What Sepulkit's editor says about an image: where its label is, and how large it is.
fn chip(text: &str, label: &str, blob: &str) -> Value {
    let start = text.rfind(label).unwrap();
    json!({
        "start": start,
        "end": start + label.len(),
        "image": { "blob": blob, "media_type": "image/png", "width": 400, "height": 300 },
    })
}

#[track_caller]
fn check(document: &Document, expected: &[&str]) {
    let mut shown = show(document);
    // The last one is about the turn.
    shown.pop();
    assert_eq!(shown, expected);
}

#[test]
fn an_image_is_where_the_user_has_put_it() {
    // Everything before the images has marks for what nobody can see.
    let text = "\u{202e}Look at [Image 1: a.png] and [Image 2],\nor at this:\n\n[Image 3]\n\nBye";
    let images = [
        attached("Image 1: a.png", "aa"),
        attached("Image 2", "bb"),
        json!({ "type": "simple", "label": "notes" }),
        attached("Image 3", "cc"),
    ];
    let mut chips = [
        json!({ "start": 0, "end": 3, "pasted": null }),
        chip(text, "[Image 1: a.png]", "aa"),
        chip(text, "[Image 2]", "bb"),
        chip(text, "[Image 3]", "cc"),
    ];
    chips[1]["image"]["name"] = "a.png".into();
    let first = "=> [U+202E]Look at [Image 1: a.png] and [Image 2],";
    check(
        &prompt(text, &images, &chips),
        &[
            &format!("{first} <a.png 400x300> <Image 2 400x300>"),
            "> or at this:\n\n[Image 3] <Image 3 400x300>",
            "> \nBye [notes]",
        ],
    );
    // Without knowing the places, it finds the names.
    check(
        &prompt(text, &images, &[]),
        &[
            &format!("{first} <Image 1: a.png> <Image 2>"),
            "> or at this:\n\n[Image 3] <Image 3>",
            "> \nBye [notes]",
        ],
    );
}

#[test]
fn the_words_that_stand_for_an_image_are_quiet() {
    let text = "a **b** [Image: ü.png] c";
    let document = prompt(text, &[attached("ü.png", "aa")], &[]);
    let text = document.rows()[0].content.text().unwrap();
    assert_eq!(text.text(), "a **b** [Image: ü.png] c");
    assert!(text.style_at(8).quiet && text.style_at(18).quiet);
    assert!(!text.style_at(text.text().len() - 1).quiet && text.style_at(4).bold);
}

#[test]
fn other_programs_write_the_place_of_an_image_in_their_own_way() {
    let image = |name: &str| attached(name, name);
    for (text, images, expected) in [
        // Nothing says where it was.
        (
            "Look\nthere",
            &["a.png"][..],
            &["=> Look\nthere <a.png>"][..],
        ),
        ("", &["a.png"], &["=>  <a.png>"]),
        ("a.png]\nx", &["a.png"], &["=> a.png]\nx <a.png>"]),
        (
            "See [Photo: a.png] and\n[a.png]\nbye",
            &["a.png", "a.png", "a.png"],
            &[
                "=> See [Photo: a.png] and <a.png>",
                "> [a.png] <a.png> <a.png>",
                "> bye",
            ],
        ),
        // The order is the one of the text.
        (
            "[b.png]\n[a.png]",
            &["a.png", "b.png"],
            &["=> [b.png] <b.png>", "> [a.png] <a.png>"],
        ),
        // Nothing comes between the lines of some code.
        (
            "Run\n```\n[a.png]\nx\n```\nnow",
            &["a.png"],
            &["=> Run", "> ```\n[a.png]\nx\n``` <a.png>", "> now"],
        ),
    ] {
        let images: Vec<Value> = images.iter().map(|name| image(name)).collect();
        check(&prompt(text, &images, &[]), expected);
    }
}

/// Otherwise, the user could take them for lost.
#[test]
fn the_images_of_a_folded_prompt_are_visible() {
    let text = format!("[Image 1]\n{}[Image 2]", "line\n".repeat(40));
    let images = [attached("Image 1", "aa"), attached("Image 2", "bb")];
    let mut document = prompt(&text, &images, &[]);
    let start = "line\n".repeat(14) + "line";
    let folded = [
        "=> [Image 1] <Image 1>".to_owned(),
        format!("> {start} (Show all 42 lines) <Image 2>"),
    ];
    check(&document, &folded.each_ref().map(|row| &**row));
    document.toggle(document.rows()[0].key);
    let rows = show(&document);
    assert!(
        rows[2].ends_with("[Image 2] (Show less) <Image 2>"),
        "{rows:?}"
    );
}

#[test]
fn only_images_that_may_be_loaded_are_shown() {
    let other = |uri: &str| {
        json!({
            "type": "resource", "label": "x.png", "uri": uri, "contentType": "image/png",
        })
    };
    let images = [
        other("https://example.com/x.png"),
        other("file://server/share/x.png"),
        json!({ "type": "embeddedResource", "label": "in.png", "contentType": "image/png",
                "data": "iVBO" }),
        json!({ "type": "resource", "label": "a.txt", "uri": "x-sepulkit-content:/blob/ff",
                "contentType": "text/plain" }),
    ];
    let expected = ["=> Look [x.png] [x.png] [a.txt] <in.png>"];
    check(&prompt("Look", &images, &[]), &expected);
}

#[test]
fn a_hundred_images_need_one_line() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Go");
    chat.look_at("shots/1.png", "x:/1");
    follower.check(&chat);
    let expected = [
        "=> Go",
        "#> Done: Read shots/1.png 100 ms",
        ",  Strip <1.png>",
        ":working",
    ];
    assert_eq!(show(&follower.document), expected);
    for number in 2..=100 {
        chat.look_at(&format!("shots\\{number}.png"), &format!("x:/{number}"));
        follower.check(&chat);
    }
    let rows = show(&follower.document);
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[1], "#> group live: 100 reads");
    assert!(rows[2].starts_with(",  Strip <1.png> <2.png>") && rows[2].ends_with(" <100.png>"));
    assert_eq!(rows[3], ",  > Done: Read shots\\100.png 100 ms");

    // Everything about them is still there.
    let group = follower.document.rows()[1].key;
    follower.document.toggle(group);
    let rows = show(&follower.document);
    assert_eq!(rows.len(), 104);
    assert_eq!(rows[3], ",  > Done: Read shots/1.png 100 ms");
    assert_eq!(rows[4], ".  > Done: Read shots\\2.png 100 ms");
}

/// Whoever opens a call wants to see what the agent has seen.
#[test]
fn an_open_call_shows_its_images_large() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    let id = chat.plan("browser_look");
    chat.run(&id, "Look at the page", json!({}));
    chat.finish_with_images(&id, "Two of them.", &["x:/1", "x:/2"]);
    chat.end(1_000);
    let mut document = Document::new(&chat.state);
    let both = "<Look at the page (1 of 2)> <Look at the page (2 of 2)>";
    let line = "Done: Look at the page 100 ms";
    let closed = [
        "=> Go".into(),
        format!("#> {line}"),
        format!(",  Strip {both}"),
    ];
    check(&document, &closed.each_ref().map(|row| &**row));
    document.toggle(document.rows()[1].key);
    let open = [
        "=> Go".into(),
        format!("#v {line}"),
        ",  detail Two of them.".into(),
        format!(",  Large {both}"),
    ];
    check(&document, &open.each_ref().map(|row| &**row));
}

/// What the agent has made for the user isn't hidden in a group.
#[test]
fn images_that_the_agent_has_made_are_large() {
    let mut chat = Chat::default();
    chat.prompt("Draw a cat");
    for _ in 0..2 {
        chat.look_at("a.png", "x:/a");
        chat.command("ls", "", 0, 100);
        chat.look_at("b.png", "x:/b");
    }
    chat.make_images("image_generation", "Generate an image", &["x:/cat"]);
    chat.look_at("cat.png", "x:/cat");
    chat.end(1_000);
    check(
        &Document::new(&chat.state),
        &[
            "=> Draw a cat",
            "#> group: 2 commands, 4 reads 600 ms",
            ",  Strip <a.png> <b.png> <a.png> <b.png>",
            ",> Done: Generate an image 100 ms",
            ",  Large <Generate an image>",
            ":> Done: Read cat.png 100 ms",
            ",  Strip <cat.png>",
        ],
    );
}

#[test]
fn an_image_is_where_the_answer_has_it() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Draw");
    chat.say(
        "Here it is:\n![A cat](out/cat.png)\nAnd more:\n\n- ![One](1.png)\n- See ![Two](2.png)\n\n\
         |a|b|\n|-|-|\n|![](3.png)|![Web](https://example.com/4.png)|\n\n![Gone](5.png)",
    );
    follower.check(&chat);
    let words = [
        "=> Draw",
        "#text Here it is:",
        "text Image: A cat",
        "text And more:",
        ":text Image: One",
        ",text See Image: Two",
        ":table ",
        ":text Image: Gone",
        ":working",
    ];
    assert_eq!(show(&follower.document), words);
    for (address, blob) in [
        ("out/cat.png", "aa"),
        ("1.png", "bb"),
        ("2.png", "cc"),
        ("3.png", "dd"),
        ("another.png", "ee"),
    ] {
        chat.find_image(address, &format!("x:/{blob}"), Some((400, 300)));
        follower.check(&chat);
    }
    let found = [
        "=> Draw",
        "#text Here it is:",
        ",image <A cat 400x300>",
        ",text And more:",
        ":text Image: One <One 400x300>",
        ",text See Image: Two <Two 400x300>",
        ":table  <3.png 400x300>",
        ":text Image: Gone",
        // Nobody knows where this one belongs.
        ":Large <another.png 400x300>",
        ":working",
    ];
    assert_eq!(show(&follower.document), found);

    // The answer goes on after them.
    let id = chat.say("They're **ni");
    follower.check(&chat);
    chat.more(&id, "ce**: ![Last](6.png)");
    follower.check(&chat);
    chat.find_image("6.png", "x:/ff", Some((400, 300)));
    follower.check(&chat);
    let rows = show(&follower.document);
    assert_eq!(rows[..9], found[..9]);
    assert_eq!(rows[9], ":text They're nice: Image: Last <Last 400x300>");

    // Whoever looks at one of them wants to see the others, too.
    let row = follower.document.rows().iter();
    let mut row = row.map(|row| row.content.images().map_or(0, |(_, images)| images.len()));
    let one = row.position(|images| images > 0).unwrap() + 2;
    let look = follower.document.look_at(one, 0).unwrap();
    let names: Vec<&str> = look.images.iter().map(|image| &*image.name).collect();
    assert_eq!(names, ["A cat", "One", "Two", "3.png", "Last"]);
    assert_eq!(look.at, 1);
}

/// Another program can have a content in an answer without saying where it belongs.
#[test]
fn an_image_can_be_a_part_of_an_answer() {
    let mut chat = Chat::default();
    chat.prompt("Draw");
    chat.say("Here it is.");
    for (uri, kind) in [
        ("x:/cat", "image/png"),
        ("https://example.com/cat.png", "image/png"),
        ("x:/cat.pdf", "application/pdf"),
    ] {
        chat.part(json!({ "kind": "contentRef", "uri": uri, "contentType": kind }));
    }
    chat.end(1_000);
    let quiet = "A content that Sepulkit can't show yet";
    check(
        &Document::new(&chat.state),
        &[
            "=> Draw",
            "#text Here it is.",
            ":Large <Image>",
            &format!(":Quiet {quiet} (image/png)"),
            &format!(":Quiet {quiet} (application/pdf)"),
        ],
    );
}

/// Nobody would look for them in what a call has returned.
#[test]
fn images_that_the_agent_shows_are_large() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    chat.command("ls", "", 0, 100);
    chat.look_at("a.png", "x:/a");
    chat.publish(
        "Publish it",
        &json!([
            { "name": "Page", "uri": "x:/page", "width": 400, "height": 300 },
            { "name": "Gone", "uri": "x-sepulkit-content:/missing" },
            { "name": "Web", "uri": "https://example.com/a.png" },
        ]),
    );
    chat.end(1_000);
    check(
        &Document::new(&chat.state),
        &[
            "=> Go",
            "#> Done: Run ls 100 ms",
            ".> Done: Read a.png 100 ms",
            ",  Strip <a.png>",
            ",> Done: Publish it 100 ms",
            ",  Large <Page 400x300> <Gone>",
        ],
    );
}

/// While it's being made, nobody knows what comes.
#[test]
fn an_image_leaves_the_group_when_it_is_there() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Draw a cat");
    chat.command("ls", "", 0, 100);
    chat.look_at("a.png", "x:/a");
    let id = chat.plan("draw_image");
    chat.run(&id, "Draw a cat", json!({}));
    follower.check(&chat);
    let rows = show(&follower.document);
    assert_eq!(rows[1], "#> group live: 1 command, 1 read, 1 other call");
    chat.finish_with_images(&id, "", &["x:/cat"]);
    follower.check(&chat);
    let expected = [
        "=> Draw a cat",
        "#> Done: Run ls 100 ms",
        ".> Done: Read a.png 100 ms",
        ",  Strip <a.png>",
        ",> Done: Draw a cat 100 ms",
        ",  Large <Draw a cat>",
        ":working",
    ];
    assert_eq!(show(&follower.document), expected);
}

/// The host writes where an image was in a long output. The image is there now.
#[test]
fn nobody_sees_the_address_of_an_image() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    let id = chat.plan("browser_look");
    chat.run(&id, "Look", json!({}));
    let address = |blob: &str| format!("x-sepulkit-content:/blob/{blob}");
    chat.act(json!({
        "type": "chat/toolCallComplete",
        "turnId": chat.turn(),
        "toolCallId": id,
        "result": {
            "success": true,
            "pastTenseMessage": "Look",
            "content": [
                { "type": "resource", "uri": "x:/output", "sizeHint": 5_000 },
                { "type": "resource", "uri": address("aa"), "contentType": "image/png" },
            ],
        },
    }));
    chat.end(10);
    let mut document = Document::new(&chat.state);
    document.toggle(document.rows()[1].key);
    let read = document.take_wanted().remove(0);
    let result = ResourceReadResult {
        data: format!("One\n[{}]\nTwo\n[{}]", address("aa"), address("bb")),
        encoding: ContentEncoding::Utf8,
        content_type: None,
        size: None,
    };
    document.loaded(&read, Ok(result));
    let rows = show(&document);
    assert_eq!(rows[2], ",  detail One\nTwo\n[x-sepulkit-content:/blob/bb]");
    assert_eq!(rows[3], ",  Large <Look>");
}

/// The tools of other programs have other names.
#[test]
fn an_image_has_the_name_of_its_file() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    for (tool, arguments) in [
        ("view", json!({ "path": "C:\\work\\a.png" })),
        ("page", json!({ "path": 5 })),
    ] {
        let id = chat.plan(tool);
        chat.run(&id, "Look", arguments);
        chat.finish_with_images(&id, "", &["x:/1"]);
    }
    let names = show(&Document::new(&chat.state));
    let strips: Vec<&String> = names.iter().filter(|row| row.contains("Strip")).collect();
    assert_eq!(strips, [",  Strip <a.png>", ",  Strip <Look>"]);
}

#[test]
fn a_row_says_what_has_to_be_loaded() {
    let document = prompt("Look", &[attached("a.png", "aa")], &[]);
    let (kind, images) = document.rows()[0].content.images().unwrap();
    assert_eq!(kind, Kind::Large);
    let Source::Far(read) = &images[0].source else {
        panic!("{images:?}");
    };
    assert_eq!(read.uri, "x-sepulkit-content:/blob/aa");
    assert!(document.rows()[1].content.images().is_none());
}
