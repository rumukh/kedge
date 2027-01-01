//! Images that a log only names: files that the user has attached, and what the agent has shown or
//! named in its answers.

use super::*;
use copilot::{drawn, published};
use sepulkit_core::message::Picture;

/// What the model gets of the first prompt, and the images that clients show with it. The folder of
/// the test is `~`.
fn show_prompt(sepulkit: &Sepulkit, copilot: &Copilot, id: SessionId) -> [Vec<String>; 2] {
    let reader = sepulkit.store.read(id).unwrap();
    let head = reader.heads(None, usize::MAX).unwrap().remove(0);
    let parts = head.message.parts.iter().map(|part| match part {
        Part::Text(text) => text.replace(&copilot.path(""), "~"),
        Part::Image { blob, media_type } => format!("<{} {media_type}>", &blob.0[..4]),
        Part::File { .. } => unreachable!("only images are imported"),
    });
    let images = head.extra["message"]["attachments"].as_array().unwrap();
    let images = images.iter().map(|image| {
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        let size = &image["_meta"]["sepulkit"];
        let address = text(&image["uri"]).replace("x-sepulkit-content:", "");
        let address = &address[..address.len().min(10)];
        let (name, kind) = (text(&image["label"]), text(&image["contentType"]));
        format!(
            "{name}: {address} {kind} {}x{}",
            size["width"], size["height"]
        )
    });
    [parts.collect(), images.collect()]
}

/// The images that the calls and the answers of a session show to the user. In an answer, each has
/// its place and an address.
fn show_pictures(sepulkit: &Sepulkit, id: SessionId) -> Vec<String> {
    let show = |it: &Picture| {
        let blob = it.blob.as_ref().map_or("-", |blob| &blob.0[..4]);
        let (width, height) = it.size.unwrap_or_default();
        format!("{}: {blob} {} {width}x{height}", it.name, it.media_type)
    };
    let reader = sepulkit.store.read(id).unwrap();
    let heads = reader.heads(None, usize::MAX).unwrap().into_iter();
    let turns = heads.map(|head| reader.turn(head.id).unwrap().unwrap());
    let items = turns.flat_map(|turn| turn.items);
    let pictures = items.flat_map(|item| match item {
        Item::Call(call) => {
            let CallState::Ended(result) = call.state else {
                panic!("it has ended");
            };
            result.pictures.iter().map(show).collect()
        }
        Item::Text { pictures, .. } => {
            let pictures = pictures.iter();
            let pictures = pictures.map(|it| (it.at, &it.address, show(&it.picture)));
            let show = |(at, address, picture)| format!("{at} {address} = {picture}");
            pictures.map(show).collect()
        }
        _ => Vec::new(),
    });
    pictures.collect()
}

/// Copilot's own copies can be gone tomorrow.
#[test]
fn files_that_the_user_has_attached_are_kept() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    let id = log.id;
    let cat = drawn(40, 30);
    // This one is newer than the prompt, so it isn't what the user has attached.
    fs::write(copilot.path("changed.png"), &cat).unwrap();
    let files = [
        copilot.file("cat.png", &cat),
        copilot.file("large.png", &drawn(4_000, 40)),
        copilot.path("changed.png"),
        copilot.file("text.png", b"only text"),
        copilot.path("gone.png"),
        r"\\server\share\far.png".into(),
        copilot.path("notes.txt"),
    ];
    let mut attachments = files.map(|path| json!({ "type": "file", "path": path }));
    attachments[0]["displayName"] = "My cat".into();
    let prompt = json!({ "content": "Look", "attachments": attachments });
    log.add("user.message", prompt);
    log.reply("Nice.");
    let start = log.text();
    log.prompt("Once more");
    let sepulkit = Sepulkit::new(&copilot);
    let totals = sepulkit.import(id).unwrap().totals;
    assert_eq!((totals.images, totals.images_missing), (2, 4));

    let [parts, shown] = show_prompt(&sepulkit, &copilot, id);
    let name = &blob(&cat).0[..4];
    let missing = "[An image was here, but Copilot hasn't kept it.]";
    let expected = [
        "Look\nAttached: ~notes.txt",
        "Attached: ~cat.png",
        &format!("<{name} image/png>"),
        "Attached: ~large.png",
        &parts[4],
        "Attached: ~changed.png",
        missing,
        "Attached: ~text.png",
        missing,
        "Attached: ~gone.png",
        missing,
        r"Attached: \\server\share\far.png",
        missing,
    ];
    assert_eq!(parts, expected);
    // Models only take images up to this size.
    let large = &shown[1];
    assert!(large.starts_with("large.png: /blob/") && large.ends_with(" image/png 2000x20"));
    let expected = [
        &format!("My cat: /blob/{name} image/png 40x30"),
        large,
        "changed.png: /missing image/* nullxnull",
        "text.png: /missing image/* nullxnull",
        "gone.png: /missing image/* nullxnull",
        "far.png: /missing image/* nullxnull",
    ];
    assert_eq!(shown, expected);
    assert_eq!(sepulkit.store.blobs().read(&blob(&cat)).unwrap(), cat);

    // From now on, it doesn't matter what's there. The same version of Sepulkit also makes the same of
    // the same log.
    fs::remove_file(copilot.path("cat.png")).unwrap();
    copilot.file("gone.png", &drawn(7, 7));
    log.go_back_to(&start);
    log.prompt("Now for something else");
    sepulkit.import(id).unwrap();
    assert_eq!(show_prompt(&sepulkit, &copilot, id), [parts, shown.clone()]);
    let branches = sepulkit.store.read(id).unwrap().branches().unwrap();
    assert_eq!(branches.len(), 1, "only what the user has gone back from");
    // Another one can have better luck.
    let sepulkit = sepulkit.with_version(0, &copilot, id);
    sepulkit.import(id).unwrap();
    let [_, again] = show_prompt(&sepulkit, &copilot, id);
    assert_eq!(again[..4], shown[..4]);
    assert!(again[4].starts_with("gone.png: /blob/") && again[4].ends_with(" 7x7"));
}

#[test]
fn what_the_agent_has_published_is_in_the_conversation() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    let id = log.id;
    let page = copilot.file("page.png", &drawn(40, 30));
    let menu = copilot.file("menu.png", &drawn(20, 10));
    let file = |path: &str| json!({ "file": published("", "", path, None)["file"] });
    let result = json!({ "version": 1, "attachments": [
        published("image", "Start page", &page, None),
        { "kind": "comparison", "title": "Menu", "before": file(&page), "after": file(&menu) },
        // It has changed since then.
        published("image", "Old", &page, Some(b"something else")),
        published("image", "Gone", &copilot.path("gone.png"), None),
        published("document", "Notes", &copilot.path("notes.md"), None),
    ] });
    log.prompt("Draw it.");
    let message = json!({ "message": "Here it is.", "attachments": [] });
    log.call("1", "publish_chat_update", message.clone());
    log.result("1", &result.to_string());
    // The agent can also say it itself.
    let request = json!({ "toolCallId": "2", "name": "publish_chat_update", "arguments": message });
    let said = json!({ "content": "Here it is.", "toolRequests": [request] });
    log.add("assistant.message", said);
    log.result("2", "It didn't work.");

    let sepulkit = Sepulkit::new(&copilot);
    let totals = sepulkit.import(id).unwrap().totals;
    assert_eq!((totals.images, totals.images_missing), (3, 2));
    let shown = sepulkit.show(id);
    let words = shown.iter().map(|line| line.split(" |").next().unwrap());
    let expected = [
        "Draw it. [m-1 high]",
        "  Here it is.",
        "  > Publish it",
        "  Here it is.",
        "  > Publish it",
    ];
    assert_eq!(words.take(5).collect::<Vec<_>>(), expected);
    let [page_name, menu_name] =
        [(40, 30), (20, 10)].map(|(width, height)| blob(&drawn(width, height)).0[..4].to_owned());
    let expected = [
        format!("Start page: {page_name} image/png 40x30"),
        format!("Menu, before: {page_name} image/png 40x30"),
        format!("Menu, after: {menu_name} image/png 20x10"),
        "Old: -  0x0".into(),
        "Gone: -  0x0".into(),
    ];
    assert_eq!(show_pictures(&sepulkit, id), expected);

    fs::remove_file(&page).unwrap();
    let sepulkit = sepulkit.with_version(0, &copilot, id);
    sepulkit.import(id).unwrap();
    assert_eq!(show_pictures(&sepulkit, id), expected);
    assert!(sepulkit.store.blobs().read(&blob(&drawn(40, 30))).is_ok());
}

/// Nobody has promised what their results look like.
#[test]
fn images_that_a_tool_has_made_are_found() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    let cat = copilot.file("cat.png", &drawn(40, 30));
    let result = json!({ "path": cat, "sketch": copilot.path("gone.png") }).to_string();
    log.prompt("Draw a cat");
    log.call("1", "image_generation", json!({ "prompt": "a cat" }));
    log.result("1", &result);
    // This one is there already.
    log.call("2", "image_generation", json!({ "prompt": "a cat" }));
    let image = log.image(&drawn(40, 30));
    let complete = json!({ "toolCallId": "2", "success": true,
        "result": { "content": result, "binaryResultsForLlm": [image] } });
    log.add("tool.execution_complete", complete);
    // And this one was only for the agent.
    log.call("3", "view", json!({ "path": cat }));
    log.result("3", &result);
    let sepulkit = Sepulkit::new(&copilot);
    let totals = sepulkit.import(log.id).unwrap().totals;
    assert_eq!((totals.images, totals.images_missing), (2, 0));
    let expected = format!("cat.png: {} image/png 40x30", &blob(&drawn(40, 30)).0[..4]);
    assert_eq!(show_pictures(&sepulkit, log.id), [expected]);
}

/// Where they are in it is kept as well.
#[test]
fn images_that_an_answer_names_are_kept() {
    let copilot = Copilot::new();
    let mut log = copilot.session(1);
    let id = log.id;
    let about = log.folder.join("workspace.yaml");
    let here = copilot.path("").replace('\\', "/");
    let text = fs::read_to_string(&about).unwrap();
    fs::write(about, text.replace("C:\\work\\project", &here)).unwrap();

    let cat = drawn(40, 30);
    copilot.file("my cat.png", &cat);
    copilot.file("text.png", b"only text");
    copilot.file("notes.md", b"only text");
    fs::write(copilot.path("changed.png"), &cat).unwrap();
    let start = "It's done:\n\n![Before](my%20cat.png) ![After](<my cat.png>)\n\n";
    let end = "Not these: `![](my%20cat.png)`, ![](gone.png), ![A](text.png), ![B](changed.png), \
        ![C](notes.md), ![D](https://example.com/my%20cat.png)";
    log.prompt("Draw a cat.");
    log.add(
        "assistant.message",
        json!({ "content": format!("{start}{end}"), "reasoningText": "Hm.", "toolRequests": [] }),
    );

    let sepulkit = Sepulkit::new(&copilot);
    let totals = sepulkit.import(id).unwrap().totals;
    // Whether the others were ever there is unknown.
    assert_eq!((totals.images, totals.images_missing), (2, 0));
    let (first, last) = (start.len(), start.len() + end.len());
    let name = &blob(&cat).0[..4];
    let expected = [
        format!("{first} my%20cat.png = Before: {name} image/png 40x30"),
        format!("{first} my cat.png = After: {name} image/png 40x30"),
        format!("{last} gone.png = gone.png: -  0x0"),
        format!("{last} text.png = A: -  0x0"),
        format!("{last} changed.png = B: -  0x0"),
    ];
    assert_eq!(show_pictures(&sepulkit, id), expected);

    fs::remove_file(copilot.path("my cat.png")).unwrap();
    let sepulkit = sepulkit.with_version(0, &copilot, id);
    sepulkit.import(id).unwrap();
    assert_eq!(show_pictures(&sepulkit, id), expected);
    assert_eq!(sepulkit.store.blobs().read(&blob(&cat)).unwrap(), cat);
}

/// Images from everywhere, in a session that isn't complete yet.
#[test]
fn two_imports_have_the_same_images_as_one() {
    import_twice(|copilot, log| {
        let shot = log.image(&drawn(30, 20));
        let cat = copilot.file("cat.png", &drawn(40, 30));
        let gone = copilot.path("gone.png");
        let file = |path: &str| json!({ "type": "file", "path": path });
        let attachments = json!([shot, file(&cat), file(&gone)]);
        log.add(
            "user.message",
            json!({ "content": "Look", "attachments": attachments }),
        );
        log.call("1", "publish_chat_update", json!({ "message": "Here." }));
        let result = json!({ "attachments": [
            published("image", "Cat", &cat, None),
            published("image", "Gone", &gone, None),
        ] });
        log.result("1", &result.to_string());
        log.reply(&format!("One:\n\n![Cat](<{cat}>)\n\nTwo: ![](<{gone}>)"));
    });
}
