//! Recordings that the user has sent, those that the agent has heard, and those that it shows.

use serde_json::Value;

use super::*;

const END: &str = "x-sepulkit-content:/blob/aa?millis=156000";

#[track_caller]
fn check(document: &Document, expected: &[&str]) {
    let mut shown = show(document);
    // The last one is about the turn.
    shown.pop();
    assert_eq!(shown, expected);
}

fn prompt(text: &str, origin: &str, attachments: &[Value], files: &[&str]) -> Document {
    let chips = files.iter().map(|path| {
        let start = text.find(path).unwrap();
        let file = json!({ "path": path, "label": path });
        json!({ "start": start, "end": start + path.len(), "file": file })
    });
    let chips: Vec<Value> = chips.collect();
    let mut chat = Chat::default();
    chat.start(json!({
        "text": text,
        "origin": { "kind": origin },
        "attachments": attachments,
        "_meta": { "sepulkit": { "chips": chips } },
    }));
    chat.end(1_000);
    Document::new(&chat.state)
}

#[test]
fn a_prompt_has_the_recordings_that_the_user_has_named() {
    let end =
        json!({ "type": "resource", "label": "end.ogg", "uri": END, "contentType": "audio/ogg" });
    let notes = json!({ "type": "simple", "label": "notes" });
    let text = "Is `sounds/jump.wav` as loud as the end, `src/main.rs`?";
    let files = ["sounds/jump.wav", "src/main.rs"];
    let attachments = [end.clone(), notes, end];
    let both = "<Recording: jump.wav> <Recording: end.ogg, 2:36>";
    check(
        &prompt(text, "user", &attachments, &files),
        &[&format!("=> {text} [notes] {both}")],
    );
    // Whoever else has written it could name any file.
    let rows = show(&prompt(text, "agent", &attachments, &files));
    let only = "[notes] <Recording: end.ogg, 2:36>";
    assert_eq!(rows[0], format!("=> {text} (Another agent) {only}"));
}

/// Like images, they'd push the conversation out of the window. But everybody can still get to each of them.
#[test]
fn a_group_shows_the_newest_recordings() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Compare them");
    let hear = |chat: &mut Chat, number: usize| {
        let uri = format!("x-sepulkit-content:/blob/{number}?millis={number}000");
        chat.hear(&format!("sounds/{number}.ogg"), &uri);
    };
    let row = |number: usize| format!(",  0 more and <Recording: {number}.ogg, {number} s>");
    hear(&mut chat, 1);
    follower.check(&chat);
    let first = "> Done: Read sounds/1.ogg 100 ms";
    let expected = ["=> Compare them", &format!("#{first}"), &row(1), ":working"];
    assert_eq!(show(&follower.document), expected);

    for number in 2..=5 {
        hear(&mut chat, number);
        follower.check(&chat);
    }
    let newest = (3..=5).map(|number| format!(" <Recording: {number}.ogg, {number} s>"));
    let closed = [
        "=> Compare them".to_owned(),
        "#> group live: 5 reads".to_owned(),
        format!(",  2 more and{}", newest.collect::<String>()),
        // The newest step is always there, but its recording is already above it.
        ",  > Done: Read sounds/5.ogg 100 ms".to_owned(),
        ":working".to_owned(),
    ];
    assert_eq!(show(&follower.document), closed);
    let row_of_all = &follower.document.rows()[2];
    let expected = [
        Spot::Toggle,
        Spot::Recording(2),
        Spot::Recording(3),
        Spot::Recording(4),
    ];
    assert_eq!(spots(&row_of_all.content), expected);

    // Then each of them is where the agent has heard it.
    let key = row_of_all.key;
    follower.document.toggle(key);
    let rows = show(&follower.document);
    assert_eq!(rows.len(), 13);
    assert_eq!(rows[1], "#v group live: 5 reads");
    assert_eq!(rows[2], format!(".  {first}"));
    assert_eq!(rows[3].trim(), row(1).trim().replacen(',', ",  ", 1));
    follower.document.toggle(Document::opener(key));
    assert_eq!(show(&follower.document), closed);
}

#[test]
fn an_answer_shows_its_recordings() {
    let mut chat = Chat::default();
    let mut follower = Follower::new();
    chat.prompt("Make two sounds");
    chat.say("Here:\n![The ending](out/end.ogg)\nAnd ![](jump.wav) with ![A cat](cat.png).\n\n![Gone](gone.mp3)");
    follower.check(&chat);
    let words = [
        "=> Make two sounds",
        "#text Here:",
        "text Recording: The ending",
        "text And Recording: jump.wav with Image: A cat.",
        ":text Recording: Gone",
        ":working",
    ];
    assert_eq!(show(&follower.document), words);
    chat.find_recording("out/end.ogg", "x-sepulkit-content:/blob/aa", Some(156_000));
    follower.check(&chat);
    chat.find_recording("jump.wav", "x-sepulkit-content:/blob/bb", None);
    follower.check(&chat);
    chat.find_image("cat.png", "x-sepulkit-content:/blob/cc", Some((40, 30)));
    follower.check(&chat);
    let shown = [
        "=> Make two sounds",
        "#text Here:",
        ",image <Recording: The ending, 2:36>",
        ",text And Recording: jump.wav with Image: A cat. <A cat 40x30> <Recording: jump.wav>",
        ":text Recording: Gone",
        ":working",
    ];
    assert_eq!(show(&follower.document), shown);

    // Nobody knows where this one belongs.
    chat.find_recording("another.ogg", "x-sepulkit-content:/blob/dd", Some(400));
    chat.end(1_000);
    follower.check(&chat);
    let last = ":0 more and <Recording: another.ogg, 0.4 s>";
    assert_eq!(show(&follower.document)[5], last);
}

/// It's the same one, so it plays in both places.
#[test]
fn a_recording_is_the_same_wherever_it_is() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    chat.hear("out/end.ogg", END);
    chat.say("![The ending](out/end.ogg)");
    chat.find_recording("out/end.ogg", "x-sepulkit-content:/blob/aa", Some(156_000));
    chat.end(1_000);
    let document = Document::new(&chat.state);
    let all = document
        .rows()
        .iter()
        .flat_map(|row| row.content.recordings());
    let all: Vec<&Recording> = all.collect();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].source, all[1].source);
    assert_eq!([&*all[0].name, &*all[1].name], ["end.ogg", "The ending"]);
}

/// The host writes where a recording was in a long output. It's below that now.
#[test]
fn nobody_sees_the_id_of_a_recording() {
    let mut chat = Chat::default();
    chat.prompt("Go");
    let id = chat.hear("end.ogg", END);
    chat.end(10);
    let mut document = Document::new(&chat.state);
    document.toggle(document.rows()[1].key);
    let open = [
        "=> Go",
        "#v Done: Read end.ogg 100 ms",
        ",  detail /work/app/end.ogg",
        ",  detail It's a recording.",
        ",  0 more and <Recording: end.ogg, 2:36>",
    ];
    let shown = show(&document);
    assert_eq!(shown[1], open[1], "{id}");
    assert_eq!(shown[shown.len() - 3..shown.len() - 1], open[3..]);
}
