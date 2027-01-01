//! Recordings in a conversation. Nobody hears anything of them here, see [`Nowhere`].

use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use gpui_kit::{
    MouseButton, point, px,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use sepulkit_desktop::{
    sound::Trouble,
    store::Store,
    view::sound::{Nowhere, is_on},
};
use sepulkit_link::devices::Rights;
use sepulkit_tests::script::{prompt, say};

use crate::{
    devices::{find, server, with_server},
    driver::{Driver, Part, Test, play as play_with},
    pair::Weather,
    rig::Rig,
    tests::{into_the_text, project, send, start, state_of, tell_the_rig, until_told},
};

pub const ALL: &[Test] = &[
    ("a_recording_plays_with_one_click", || {
        let rig = Rig::with_host();
        Part::start(&rig, "recordings/one").finish();
    }),
    ("a_recording_says_why_nobody_hears_it", || {
        let rig = Rig::with_host();
        Part::start(&rig, "recordings/trouble").finish();
    }),
    ("a_recording_of_another_device_never_plays_later", || {
        with_server(Rights::ViewOnly, async |pair| {
            fs::write(pair.server.project().join("end.wav"), silence(60)).unwrap();
            let mut owner = pair.server.client().await;
            let talk = owner.new_session(&pair.server).await;
            owner
                .ask(&talk, &prompt("Made there", &[say(ANSWER)]))
                .await;
            let part = Part::start(&pair.laptop, "recordings/there");
            pair.laptop.wait_for_file("open");
            // Nobody in the window knows yet that nothing gets through any more.
            pair.line.forget();
            pair.line.set(Weather::Gone);
            fs::write(pair.laptop.place.folder.join("gone"), "").unwrap();
            pair.laptop.wait_for_file("heard");
            pair.line.set(Weather::Fine);
            part.finish();
        });
    }),
];

pub fn play(part: &str) {
    match part {
        "recordings/one" => play_with(one_click),
        "recordings/trouble" => play_with(trouble),
        "recordings/there" => play_with(on_another_device),
        _ => panic!("nobody knows the part {part}"),
    }
}

const ANSWER: &str = "It's much shorter than this one:\n\n![The end](end.wav)";

const PLAY: &str = "Play The end, 1:00";
const PAUSE: &str = "Pause The end, 1:00";

/// A recording in which nobody would hear anything.
fn silence(seconds: u32) -> Vec<u8> {
    let (rate, size) = (8_000_u32, 8_000 * seconds);
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + size).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend(rate.to_le_bytes());
    wav.extend(rate.to_le_bytes());
    wav.extend(b"\x01\0\x08\0data");
    wav.extend(size.to_le_bytes());
    wav.resize(wav.len() + size as usize, 128);
    wav
}

/// What's played from now on: how many bytes it has, and where it begins.
#[derive(Clone)]
struct Played(Arc<Mutex<Vec<(usize, Duration)>>>);

impl Played {
    fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    /// Waits for the one with this number. Its beginning is in whole seconds.
    async fn until(&self, app: &mut Driver, number: usize) -> (usize, u64) {
        app.until("the sound", |_, _| {
            let played = self.0.lock().unwrap();
            let (size, from) = *played.get(number - 1)?;
            Some((size, from.as_secs()))
        })
        .await
    }
}

fn listen(app: &mut Driver, trouble: Option<Trouble>) -> Played {
    let played = Played(Arc::default());
    let nowhere = Nowhere {
        trouble,
        played: played.0.clone(),
        ..Nowhere::default()
    };
    app.window(|_, cx| cx.set_global(nowhere));
    played
}

/// Waits until a screen reader says something that fits to this. Returns all of it.
async fn until_label(app: &mut Driver, what: &str, is_it: impl Fn(&str) -> bool) -> String {
    let start = Instant::now();
    loop {
        let labels: Vec<String> = app.window(|window, cx| {
            window.render_frame(cx);
            let elements = window.elements().into_iter();
            elements
                .filter_map(|it| it.label().map(str::to_owned))
                .collect()
        });
        if let Some(label) = labels.iter().find(|label| is_it(label)) {
            return label.clone();
        }
        if start.elapsed() > Duration::from_secs(60) {
            app.picture("in-vain");
            panic!("nothing says {what:?}: {labels:?}");
        }
        app.wait(Duration::from_millis(5)).await;
    }
}

/// Clicks on the button of this recording. What's in the middle is the track, once it has started.
fn click(app: &mut Driver, label: &str) {
    let bounds = app.window(|window, cx| {
        window.render_frame(cx);
        window.find_by_label(label).bounds()
    });
    let place = point(bounds.left() + px(12.0), bounds.center().y);
    app.click_at(place, MouseButton::Left, 1);
}

async fn until_says(app: &mut Driver, label: &str) {
    until_label(app, label, |it| it == label).await;
}

/// The user names a recording, and the answer has another one.
async fn ask(app: &mut Driver) -> PathBuf {
    let project = PathBuf::from(project());
    let jump = project.join("jump.wav");
    fs::write(&jump, silence(3)).unwrap();
    fs::write(project.join("end.wav"), silence(60)).unwrap();
    start(app).await;
    app.drop_files(std::slice::from_ref(&jump), into_the_text);
    send(app, "Is it short enough?", &[say(ANSWER)]).await;
    app.until_turns(1).await;
    until_says(app, "Play jump.wav").await;
    until_says(app, PLAY).await;
    jump
}

async fn one_click(app: &mut Driver) {
    let played = listen(app, None);
    ask(app).await;
    app.picture("recordings");
    assert_eq!(played.count(), 0);
    click(app, "Play jump.wav");
    assert_eq!(played.until(app, 1).await, (24_044, 0));
    // Nobody knew before how long this one is.
    until_says(app, "Pause jump.wav, 5 s").await;
    until_says(app, PLAY).await;

    // Only one plays at a time. This one is so long that it comes in several pieces.
    click(app, PLAY);
    assert_eq!(played.until(app, 2).await, (480_044, 0));
    until_says(app, PAUSE).await;
    until_says(app, "Play jump.wav").await;
    app.picture("plays");
    for key in ["f6", "end", "shift-tab", "right"] {
        app.press(key);
    }
    let (size, before) = played.until(app, 3).await;
    assert_eq!(size, 480_044);
    assert!((5..30).contains(&before), "{before}");

    // Nobody could stop it from there, so it's quiet.
    app.press("ctrl-n");
    app.until_it("silence", |_, cx| !is_on(cx)).await;
    app.press("ctrl-tab");
    until_says(app, PLAY).await;
    assert_eq!(played.count(), 3);
    click(app, PLAY);
    let (_, after) = played.until(app, 4).await;
    assert!(after >= before, "{after} {before}");

    click(app, PAUSE);
    until_says(app, PLAY).await;
    assert!(app.window(|_, cx| !is_on(cx)));
}

async fn trouble(app: &mut Driver) {
    listen(app, Some(Trouble::NoDevice));
    let jump = ask(app).await;
    click(app, PLAY);
    let why = "There's nothing to hear it with. Connect headphones or speakers, and try it again.";
    until_says(app, &format!("{PLAY}. {why}")).await;
    app.picture("no-device");

    // Nothing here knows this kind of file, but maybe another program does.
    listen(app, Some(Trouble::Unfit));
    click(app, &format!("{PLAY}. {why}"));
    until_says(app, &format!("{PLAY}. It's open in your own player.")).await;
    let opened = app.window(|_, cx| cx.global::<Store>().folder().join("opened"));
    let folders = fs::read_dir(opened).unwrap();
    let copies = folders.flat_map(|folder| fs::read_dir(folder.unwrap().path()).unwrap());
    let copies: Vec<PathBuf> = copies.map(|copy| copy.unwrap().path()).collect();
    let [copy] = &copies[..] else {
        panic!("{copies:?}");
    };
    assert!(copy.ends_with("The end.wav"), "{copies:?}");
    assert_eq!(fs::read(copy).unwrap(), silence(60));

    // By now, something else is in there.
    let played = listen(app, None);
    fs::write(&jump, "Only a text").unwrap();
    click(app, "Play jump.wav");
    until_says(app, "Play jump.wav. This isn't a recording.").await;
    fs::remove_file(&jump).unwrap();
    click(app, "Play jump.wav. This isn't a recording.");
    let is_gone = "Play jump.wav. It couldn't be loaded: ";
    until_label(app, is_gone, |it| it.starts_with(is_gone)).await;
    assert_eq!(played.count(), 0);
}

/// Whoever may only watch hears them, too.
async fn on_another_device(app: &mut Driver) {
    let played = listen(app, None);
    app.until_it("the session of the server", |frame, cx| {
        state_of(frame, "Made there", cx).is_some()
    })
    .await;
    find(app, "server", "Made there").await;
    app.until_turns(1).await;
    until_says(app, PLAY).await;
    tell_the_rig("open");
    until_told(app, "gone").await;
    click(app, PLAY);
    let is_lost = format!("{PLAY}. It couldn't be loaded: There's no connection at the moment.");
    until_says(app, &is_lost).await;
    app.picture("lost");
    tell_the_rig("heard");
    let link = app.frame_now(|frame, cx| server(frame, cx).unwrap().link.clone());
    link.arrived().await;
    app.wait(Duration::from_secs(1)).await;
    assert_eq!(played.count(), 0);
    click(app, &is_lost);
    assert_eq!(played.until(app, 1).await, (480_044, 0));
}
