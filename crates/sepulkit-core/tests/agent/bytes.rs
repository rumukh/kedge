//! What happens when a request has too many bytes, although it has few tokens.

use sepulkit_core::message::ToolResult;

use super::*;

/// What its server takes.
const LARGE: u64 = 32 << 20;
/// The same for Gemini.
const SMALL: u64 = 5 << 20;

fn claude() -> ModelChoice {
    ModelChoice {
        max_request_bytes: Some(LARGE),
        ..model("claude-opus-5.6")
    }
}

fn gemini() -> ModelChoice {
    ModelChoice {
        max_request_bytes: Some(SMALL),
        ..model("gemini-4-neon")
    }
}

/// It can hear.
fn astra() -> ModelChoice {
    ModelChoice {
        max_request_bytes: Some(LARGE),
        accepts_audio: true,
        ..model("gpt-6.3-astra")
    }
}

/// An image whose ID says how many KB it has.
fn image(number: u64, kilobytes: u64) -> Part {
    Part::Image {
        blob: BlobId(format!("{number:08x}-{kilobytes}")),
        media_type: "image/png".into(),
    }
}

/// The same for a song of 2:36 minutes.
fn recording(number: u64, kilobytes: u64) -> Part {
    Part::File {
        blob: BlobId(format!("{number:08x}-{kilobytes}")),
        media_type: "audio/ogg".into(),
        millis: Some(156_000),
    }
}

fn size_of(blob: &BlobId) -> Option<u64> {
    let (_, kilobytes) = blob.0.split_once('-')?;
    Some(kilobytes.parse::<u64>().ok()? * 1_000)
}

fn parts_of(message: &Message) -> &[Part] {
    match message {
        Message::User(UserMessage { parts, .. })
        | Message::ToolResult(ToolResult { parts, .. }) => parts,
        Message::Assistant(_) => &[],
    }
}

/// How large its body is. Like a server, this counts the JSON, with all images as Base64.
fn bytes(request: &ModelRequest) -> u64 {
    let texts = serde_json::to_string(&request.history).unwrap().len();
    let tools = serde_json::to_string(&*request.tools).unwrap().len();
    let parts = request.history.iter().flat_map(|it| parts_of(it));
    let blobs = parts.filter_map(Part::blob);
    let blobs = blobs.map(|blob| size_of(blob).unwrap().div_ceil(3) * 4);
    (texts + tools + request.system.len()) as u64 + blobs.sum::<u64>()
}

/// The first numbers of the images that are in there.
fn numbers(request: &ModelRequest) -> Vec<u64> {
    let parts = request.history.iter().flat_map(|it| parts_of(it));
    let blobs = parts.filter_map(Part::blob);
    blobs
        .map(|blob| u64::from_str_radix(&blob.0[..8], 16).unwrap())
        .collect()
}

impl Rig {
    fn looks_at_images(model: ModelChoice) -> Self {
        let mut rig = Self::new();
        rig.agent.knows_sizes(Arc::new(size_of));
        rig.compares = false;
        rig.send(Input::UseModel(model)).unwrap();
        rig
    }

    /// One call that returns these images, each with a line of text. Returns the request before it.
    fn look_at(&mut self, images: &[Part]) -> ModelRequest {
        let (id, request) = self.ask();
        self.answer(id, vec![call("read", "{}")], StopReason::ToolCalls);
        let running = self.check(true, None);
        let parts = images.iter().flat_map(|image| {
            let note = Part::Text("Image, 1600 x 900 pixels".into());
            [note, image.clone()]
        });
        let outcome = ToolOutcome {
            parts: parts.collect(),
            ..ToolOutcome::default()
        };
        self.ran(running, outcome);
        request
    }
}

#[test]
fn many_images_and_recordings_never_make_a_request_too_large_and_need_no_summary() {
    let of_unknown_size = ModelChoice {
        max_request_bytes: None,
        ..claude()
    };
    let look: fn(u64, u64) -> Part = image;
    // With 1,600 tokens for each, that's half of what a request may have. And a song has 3,100.
    for (model, content, kilobytes, most, stretches, at_once) in [
        (claude(), look, 1_000, LARGE, 3, 6),
        (gemini(), look, 300, SMALL, 7, 6),
        // Nobody has said how much it takes.
        (of_unknown_size, look, 1_000, LARGE, 3, 6),
        (astra(), recording, 3_600, LARGE, 11, 5),
    ] {
        let mut rig = Rig::looks_at_images(model);
        rig.send(say(1, "Watch it grow.", Delivery::Queue)).unwrap();
        let mut last: Option<ModelRequest> = None;
        for number in 0..60 {
            let request = rig.look_at(&[content(number, kilobytes)]);
            assert!(bytes(&request) < most, "{number}: {}", bytes(&request));
            if number > 0 {
                assert_eq!(
                    numbers(&request).last(),
                    Some(&(number - 1)),
                    "the new one is there"
                );
            }
            // What was sent once stays the same.
            if let Some(last) = &last
                && rig.stretches().is_empty()
            {
                let json = |request: &ModelRequest, count: usize| {
                    serde_json::to_string(&request.history[..count]).unwrap()
                };
                let count = last.history.len();
                assert_eq!(json(&request, count), json(last, count));
            }
            last = Some(request);
        }
        let shrunk = rig.stretches();
        assert_eq!(shrunk.len(), stretches, "{shrunk:?}");
        for (why, outputs, images, is_summarised) in shrunk {
            assert_eq!(
                (why, outputs, is_summarised),
                (StretchReason::Full, 0, false)
            );
            assert!(images >= at_once, "{images} at once");
        }
    }
}

#[test]
fn what_goes_out_first_is_old_and_not_from_the_user() {
    let mut rig = Rig::looks_at_images(claude());
    let with = |number, images: &[Part]| {
        let Input::Prompt(mut prompt) = say(number, "Make it look like this.", Delivery::Queue)
        else {
            unreachable!("it's a prompt");
        };
        prompt.message.parts.extend(images.iter().cloned());
        Input::Prompt(prompt)
    };
    // The user's own one is the oldest.
    rig.send(with(1, &[image(100, 2_000)])).unwrap();
    for number in 0..21 {
        rig.look_at(&[image(number, 1_000)]);
    }
    let request = rig.look_at(&[]);
    assert_eq!(rig.stretches(), [(StretchReason::Full, 0, 15, false)]);
    assert_eq!(numbers(&request), [100, 15, 16, 17, 18, 19, 20]);
    let texts = readable(&request);
    assert!(
        texts[0].starts_with("User: Make it look like this."),
        "{}",
        texts[0]
    );
    let results: Vec<_> = texts
        .iter()
        .filter(|text| text.starts_with("Result: "))
        .collect();
    assert_eq!(results.len(), 21, "all text is still there");
    assert_eq!(
        results[0],
        "Result: Image, 1600 x 900 pixels \
         [You saw an image here. To see it again, run `sepulkit image 00000000` in your shell.]"
    );

    // If the user's own ones are too much by themselves, the oldest go, but not the last screenshots.
    let mut rig = Rig::looks_at_images(claude());
    let own: Vec<_> = (100..110).map(|number| image(number, 2_000)).collect();
    rig.send(with(1, &own)).unwrap();
    for number in 0..5 {
        rig.look_at(&[image(number, 1_000)]);
    }
    let request = rig.look_at(&[]);
    assert_eq!(numbers(&request), [108, 109, 0, 1, 2, 3, 4]);
    assert_eq!(rig.stretches(), [(StretchReason::Full, 0, 8, false)]);
}

/// A model that hasn't seen an image has to know that.
#[test]
fn new_images_only_go_out_if_there_is_no_room_at_all() {
    let mut rig = Rig::looks_at_images(claude());
    rig.send(say(1, "Look at all of them.", Delivery::Queue))
        .unwrap();
    rig.look_at(&[image(0, 1_000)]);
    let all: Vec<_> = (1..=30).map(|number| image(number, 1_000)).collect();
    rig.look_at(&all);
    let request = rig.look_at(&[]);
    // Four thirds of 22 MB, which is just what the server takes.
    assert_eq!(numbers(&request), (9..=30).collect::<Vec<_>>());
    assert!((29_000_000..LARGE).contains(&bytes(&request)));
    let texts = readable(&request).join("\n");
    assert!(
        texts.contains("[You saw an image here. To see it again, run `sepulkit image 00000000`")
    );
    let unseen = "[There was no room for this image, so you haven't seen it. If that happens again, make \
                  it smaller. To see it, run `sepulkit image 00000008` in your shell.]";
    assert!(texts.contains(unseen), "{texts}");

    // Already the first prompt can have too much.
    let mut rig = Rig::looks_at_images(gemini());
    let Input::Prompt(mut prompt) = say(1, "Compare them.", Delivery::Queue) else {
        unreachable!("it's a prompt");
    };
    prompt
        .message
        .parts
        .extend((0..3).map(|number| image(number, 2_000)));
    rig.send(Input::Prompt(prompt)).unwrap();
    let request = rig.look_at(&[]);
    assert_eq!(numbers(&request), [2]);
    assert_eq!(rig.stretches(), [], "it's still the first stretch");
}

/// Speech has few bytes, but a server takes only so many minutes of sound, whatever that is.
#[test]
fn nobody_gets_more_sound_than_a_server_takes() {
    const MINUTES: u64 = 5;
    let speech = |number: u64| Part::File {
        blob: BlobId(format!("{number:08x}-{}", MINUTES * 120)),
        media_type: "audio/ogg".into(),
        millis: Some(MINUTES * 60_000),
    };
    let mut rig = Rig::looks_at_images(astra());
    rig.send(say(1, "Write down what they say.", Delivery::Queue))
        .unwrap();
    for number in 0..12 {
        let request = rig.look_at(&[speech(number)]);
        let heard = numbers(&request);
        assert!(heard.len() as u64 * MINUTES <= 23, "{heard:?}");
        assert_eq!(heard.last().copied(), number.checked_sub(1));
    }
    let shrunk = rig.stretches();
    assert!(shrunk.len() > 1);
    for (why, _, recordings, is_summarised) in shrunk {
        assert_eq!((why, is_summarised), (StretchReason::Full, false));
        assert!(recordings > 1);
    }
}

/// A model that can't hear only gets a text for each of them, so nothing has to go out. But then the user
/// chooses one that can.
#[test]
fn recordings_only_count_for_models_that_can_hear() {
    let mut rig = Rig::looks_at_images(claude());
    rig.send(say(1, "Find the best one.", Delivery::Queue))
        .unwrap();
    for number in 0..20 {
        rig.look_at(&[recording(number, 3_600)]);
    }
    let request = rig.look_at(&[]);
    assert!(numbers(&request).is_empty());
    assert_eq!(rig.stretches(), []);

    rig.send(Input::UseModel(astra())).unwrap();
    let all: Vec<_> = (20..30).map(|number| recording(number, 3_600)).collect();
    rig.look_at(&all);
    let request = rig.look_at(&[]);
    // Those that it has never got don't all fit.
    assert_eq!(numbers(&request), (24..30).collect::<Vec<_>>());
    assert!(bytes(&request) < LARGE);
    assert!(
        rig.stretches()
            .iter()
            .all(|(_, _, _, is_summarised)| !is_summarised)
    );
    let texts = readable(&request).join("\n");
    for text in [
        "[A recording was here. To ask a model about it, run `sepulkit ask --attach 00000000-360 \
         'QUESTION'` in your shell.]",
        "[There was no room for this recording, so you haven't heard it. If that happens again, make it \
         smaller. To ask a model about it, run `sepulkit ask --attach 00000017-360 'QUESTION'` in your \
         shell.]",
    ] {
        assert!(texts.contains(text), "{texts}");
    }
}

/// Nobody notices a limit that's lower than what we think, except by trying.
#[test]
fn a_server_that_takes_less_than_we_think_only_says_so_once() {
    const REAL: u64 = 20_000_000;
    let mut rig = Rig::looks_at_images(claude());
    rig.send(say(1, "Watch it grow.", Delivery::Queue)).unwrap();
    let mut refused = Vec::new();
    let mut number = 0;
    while number < 60 {
        let (id, request) = rig.ask();
        let size = bytes(&request);
        rig.actions.push(Action::Ask { id, request });
        if size <= REAL {
            rig.look_at(&[image(number, 1_000)]);
            number += 1;
            continue;
        }
        refused.push(number);
        let (request, _) = rig.ask();
        let error = error(ModelErrorKind::TooManyBytes, None);
        rig.send(Input::ReplyFailed { request, error }).unwrap();
        if refused.len() == 1 {
            // Whoever reads the log knows it, too.
            rig.crash();
            rig.agent.knows_sizes(Arc::new(size_of));
            rig.actions.clear();
            rig.send(Input::Interrupt).unwrap();
        }
    }
    assert_eq!(refused, [15]);
    assert!(
        rig.stretches()
            .iter()
            .all(|(_, _, _, is_summarised)| !is_summarised)
    );

    // Another model has another server.
    rig.send(Input::UseModel(gemini())).unwrap();
    rig.look_at(&[]);
    let request = rig.look_at(&[]);
    assert_eq!(request.model, "gemini-4-neon");
    assert!(bytes(&request) < SMALL);
}

/// Then the model that writes a summary can't get the same again, either.
#[test]
fn a_conversation_can_be_too_long_and_too_large() {
    let small = ModelChoice {
        max_input_tokens: 50_000,
        ..claude()
    };
    let mut rig = Rig::looks_at_images(small);
    rig.send(say(1, "Look.", Delivery::Queue)).unwrap();
    for number in 0..10 {
        let (request, _) = rig.ask();
        let reply = AssistantMessage {
            model: "claude-opus-5.6".into(),
            // Nothing makes this shorter but a summary.
            parts: vec![text(&"y".repeat(6_000)), call("read", "{}")],
            native: None,
            stop: StopReason::ToolCalls,
            usage: Some(Usage {
                input: 1_000 + 4_200 * number,
                output: 2_600,
                ..Usage::default()
            }),
        };
        let event = ReplyEvent::Finished(Box::new(reply));
        rig.send(Input::Reply { request, event }).unwrap();
        let running = rig.check(true, None);
        let outcome = ToolOutcome {
            parts: vec![image(number, 1_000)],
            ..ToolOutcome::default()
        };
        rig.ran(running, outcome);
    }
    // The last request again, and then only a text that says what has happened.
    for images in [9, 0] {
        let (request, sent) = rig.ask();
        let last = readable(&sent).pop().unwrap();
        assert!(last.contains("Write a summary"), "{last}");
        assert_eq!(numbers(&sent).len(), images);
        if images == 0 {
            let summary = vec![text("It has looked at ten images.")];
            rig.answer(request, summary, StopReason::EndTurn);
            continue;
        }
        let error = error(ModelErrorKind::TooManyBytes, None);
        rig.send(Input::ReplyFailed { request, error }).unwrap();
    }
    let request = rig.look_at(&[]);
    assert_eq!(numbers(&request), [8, 9]);
    assert!(
        readable(&request)
            .join("\n")
            .contains("It has looked at ten images.")
    );
}

#[test]
fn a_server_that_refuses_everything_gets_less_until_the_turn_fails() {
    let refuse = |rig: &mut Rig| {
        let (request, sent) = rig.ask();
        let error = error(ModelErrorKind::TooManyBytes, None);
        rig.send(Input::ReplyFailed { request, error }).unwrap();
        sent
    };
    let mut rig = Rig::looks_at_images(claude());
    rig.send(say(1, "Look.", Delivery::Queue)).unwrap();
    for number in 0..10 {
        rig.look_at(&[image(number, 1_000)]);
    }
    assert_eq!(numbers(&refuse(&mut rig)).len(), 10);
    // There's still room for some of them, and then for none.
    let some = numbers(&refuse(&mut rig));
    assert_eq!(some, [8, 9]);
    assert!(numbers(&refuse(&mut rig)).is_empty());
    let mut tries = 3;
    while !rig.asks_nothing() {
        refuse(&mut rig);
        tries += 1;
        assert!(tries < 10);
    }
    let failed = rig.events.iter().find_map(|event| match event {
        Event::TurnEnded { end, .. } => Some(end.clone()),
        _ => None,
    });
    let Some(TurnEnd::Failed(failure)) = failed else {
        panic!("{failed:?}");
    };
    assert_eq!(failure.kind, FailureKind::TooManyBytes);

    // Something else was wrong with it, so the agent sees images again after that.
    let turn = id(1);
    rig.send(Input::Resume { turn }).unwrap();
    rig.look_at(&[image(20, 500)]);
    rig.look_at(&[image(21, 500)]);
    let request = rig.look_at(&[]);
    assert_eq!(numbers(&request), [20, 21]);
}
