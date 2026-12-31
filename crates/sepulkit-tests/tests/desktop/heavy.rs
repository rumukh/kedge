//! Whether typing and scrolling wait for an extension. This is a measurement, not a test:
//!
//! ```text
//! cargo test --release -p sepulkit-tests --test desktop -- heavy_panel
//! ```
//!
//! The panel has nearly as much as Sepulkit accepts. At first it's only there, and then everything in it
//! changes 60 times per second. `beside_boards` has a panel full of boards instead, `among_drawings` a
//! conversation that's full of drawings, and `among_images` one with thousands of images.

use std::{
    fs::File,
    io::Cursor,
    thread,
    time::{Duration, Instant, UNIX_EPOCH},
};

use gpui_kit::{App, InputEvent, ScrollDelta, ScrollEvent, Window, point, px};
use sepulkit_desktop::{sessions::By, view::app::after_paint};
use sepulkit_tests::script::{call, prompt, say};
use serde_json::json;
use tokio::sync::mpsc::unbounded_channel;

use crate::{
    copilot::{Copilot, Log},
    desktop,
    driver::{Driver, Part, Times, play as play_with},
    extensions::{CHARTS, rows, until_panel},
    pictures,
    rig::Rig,
    speed::{
        Load, host, new_log, opening, print_head, sum_up, type_during, type_during_reply,
        write_turns,
    },
    tests::start,
    windows,
};

pub fn measure() {
    measure_beside(include_str!("heavy.ts"));
}

/// The same for a panel with more boards than anybody would want at once.
pub fn measure_beside_boards() {
    measure_beside(include_str!("heavy-boards.ts"));
}

fn measure_beside(source: &str) {
    let rig = Rig::with_extensions();
    rig.file("heavy.ts", source);
    rig.start_host();
    let load = Load::new();
    Part::start(&rig, "heavy").finish();
    println!("{}", load.said());
}

pub fn play() {
    play_with(async |app: &mut Driver| {
        app.patience = Duration::from_secs(300);
        start(app).await;
        let paragraph = "Some words that take more than one line, with `code` and **more** of it, \
                         so that there is something to draw. ";
        let part = format!(
            "{}\n\n- one\n- two\n\n```rust\nfn main() {{\n    let answer = 42;\n}}\n```\n\n\
             | A | B |\n|---|---|\n| 1 | 2 |\n\n",
            paragraph.repeat(3)
        );
        app.write(&prompt("Start", &[say("Here I am.")]));
        app.press("enter");
        app.until_turns(1).await;
        // Nobody would type all of this.
        app.send(&prompt("Write a lot", &[say(&part.repeat(150))]))
            .await;
        app.until_turns(2).await;
        print_head();
        let conversation = Place::Conversation;
        idle(app, "without a panel").await;
        scroll(app, "without a panel", conversation).await;
        type_during_reply(app, "typing, without a panel").await;

        let arguments = json!({ "path": "heavy.ts" }).to_string();
        let publish = json!({ "tool": "sepulkit.publish", "arguments": arguments });
        app.until_editor().await;
        app.send(&prompt("Show a lot", &[call("ext", publish), say("Done.")]))
            .await;
        until_panel(app, Some("Round 0")).await;
        app.until_chat("the end", |chat| chat.active_turn.is_none())
            .await;
        app.picture("1-heavy");
        idle(app, "beside the panel").await;
        scroll(app, "beside the panel", conversation).await;
        scroll(app, "in the panel", Place::Panel).await;
        type_during_reply(app, "typing, beside the panel").await;

        change(app, 15).await;
        scroll(app, "beside the panel, while that changes", conversation).await;
        rest(app).await;
        change(app, 15).await;
        scroll(app, "in the panel, while that changes", Place::Panel).await;
        rest(app).await;
        change(app, 40).await;
        type_during_reply(app, "typing, while the panel changes").await;
        app.picture("2-changed");
        rest(app).await;
    });
}

/// The same for a conversation in which an extension draws something every few lines.
pub fn measure_among_drawings() {
    let rig = Rig::with_extensions();
    rig.file("charts.ts", CHARTS);
    rig.start_host();
    let load = Load::new();
    Part::start(&rig, "heavy/drawings").finish();
    println!("{}", load.said());
}

pub fn play_among_drawings() {
    play_with(async |app: &mut Driver| {
        app.patience = Duration::from_secs(300);
        start(app).await;
        let words = "Some words that take more than one line, with `code` and **more** of it. ";
        let days = "Mon,12\nTue,30\nWed,21\nThu,44\nFri,17\nSat,0\nSun,3";
        let part = format!(
            "{}\n\n```csv\nday,credits\n{days}\n```\n\n",
            words.repeat(4)
        );
        app.write(&prompt("Start", &[say("Here I am.")]));
        app.press("enter");
        app.until_turns(1).await;
        app.send(&prompt("Write a lot", &[say(&part.repeat(150))]))
            .await;
        app.until_turns(2).await;
        print_head();
        scroll(app, "as code", Place::Conversation).await;
        type_during(app, "typing, as code", part.repeat(60)).await;

        let arguments = json!({ "path": "charts.ts" }).to_string();
        let publish = json!({ "tool": "sepulkit.publish", "arguments": arguments });
        app.send(&prompt("Draw it", &[call("ext", publish), say("Done.")]))
            .await;
        app.until_turns(4).await;
        app.wait(Duration::from_secs(2)).await;
        scroll(app, "drawn", Place::Conversation).await;
        app.picture("1-drawn");
        type_during(app, "typing, drawn", part.repeat(60)).await;
        idle(app, "with drawings").await;
    });
}

/// The same for a session of Copilot whose agent has used a browser for days.
pub fn measure_among_images() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let start = Instant::now();
    let size = write_images(&copilot, &rig);
    for number in 1..=OTHERS {
        let mut log = new_log(&copilot, &rig, number, &format!("Session {number}"));
        write_turns(&mut log, 30, 12, &"a line of output\n".repeat(100));
        date_back(&log, number);
    }
    println!(
        "{IMAGES} images with {} MB are written after {:.1?}",
        size / 1_000_000,
        start.elapsed()
    );
    rig.start_host();
    let load = Load::new();
    Part::start(&rig, "heavy/images").finish();
    println!("{}", load.said());
}

const IMAGES: usize = 2_000;
const OTHERS: u128 = 20;
const WITH_IMAGES: &str = "The one with images";

/// Each is as large as a screen, and none is there twice. Returns how many bytes they have.
fn write_images(copilot: &Copilot, rig: &Rig) -> usize {
    let kinds: Vec<Vec<u8>> = thread::scope(|scope| {
        let draw = |number: usize| {
            let drawn = match number % 4 {
                0 => pictures::landscape(number, 1_920, 1_080),
                _ => pictures::window(number, 1_920, 1_080),
            };
            with_noise(&drawn)
        };
        let drawn: Vec<_> = (0..24)
            .map(|number| scope.spawn(move || draw(number)))
            .collect();
        let drawn = drawn.into_iter().map(|it| it.join().unwrap());
        drawn.collect()
    });
    let mut log = new_log(copilot, rig, OTHERS + 1, WITH_IMAGES);
    let (mut number, mut size) = (0, 0);
    let mut image = |log: &mut Log| {
        // What comes after its end doesn't belong to an image, but it makes another file of it.
        let content = [&*kinds[number % kinds.len()], &number.to_le_bytes()].concat();
        number += 1;
        size += content.len();
        log.image(&content)
    };
    for turn in 0..IMAGES / 5 {
        let attached = image(&mut log);
        let prompt =
            json!({ "content": format!("What's wrong here? ({turn})"), "attachments": [attached] });
        log.add("user.message", prompt);
        for call in 0..4 {
            let id = format!("{turn}-{call}");
            log.call(&id, "browser_screenshot", json!({ "page": call }));
            let seen = image(&mut log);
            let result = json!({ "content": "Done.", "binaryResultsForLlm": [seen] });
            let done = json!({ "toolCallId": id, "success": true, "result": result });
            log.add("tool.execution_complete", done);
        }
        log.reply("The list is **too wide**. I've changed that in `list.css`.");
    }
    date_back(&log, OTHERS + 1);
    size
}

/// The file is as old as what's in it. Otherwise, nobody knows which session comes after which in the
/// list.
fn date_back(log: &Log, number: u128) {
    let start = UNIX_EPOCH + Duration::from_secs(1_767_225_600);
    let time = start + Duration::from_secs(number as u64 * 1_000);
    let file = File::options().write(true).open(log.file()).unwrap();
    file.set_modified(time).unwrap();
}

/// The same image, but its file is about as large as that of a real screenshot. Nobody can see the
/// difference.
fn with_noise(content: &[u8]) -> Vec<u8> {
    let mut image = image::load_from_memory(content).unwrap().to_rgb8();
    let mut random = 1_u32;
    for value in image.iter_mut() {
        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *value ^= (random >> 31) as u8;
    }
    let mut content = Cursor::new(Vec::new());
    image
        .write_to(&mut content, image::ImageFormat::Png)
        .unwrap();
    content.into_inner()
}

pub fn play_among_images() {
    play_with(async |app: &mut Driver| {
        app.patience = Duration::from_secs(600);
        let count = OTHERS as usize + 1;
        app.until_it("all sessions", |frame, cx| {
            frame.hosts().read(cx).here().sessions.iter().count() == count
        })
        .await;
        let start = Instant::now();
        let hosts = app.hosts();
        let link = app.window(|_, cx| hosts.read(cx).here().link.clone());
        link.look_for_sessions().await.unwrap();
        println!("they are imported after {:.1?}", start.elapsed());
        let list = app.list();
        app.window(|_, cx| list.update(cx, |list, cx| list.group_by(By::Time, cx)));
        print_head();
        opening(app, WITH_IMAGES, "the session with images").await;
        app.press("ctrl-k");
        app.write(WITH_IMAGES);
        app.press("enter");
        app.wait(Duration::from_secs(2)).await;
        app.until_all_images().await;
        app.picture("1-end");
        idle(app, "with images").await;
        scroll(app, "among images", Place::Conversation).await;
        scroll(app, "among images, ten times as fast", Place::Far).await;
        app.picture("2-scrolled");
        type_during_reply(app, "typing, among images").await;
        idle(app, "after all of that").await;
    });
}

fn round(cx: &App, frame: &sepulkit_desktop::view::frame::Frame) -> usize {
    let rows = rows(frame, cx);
    let round = rows.iter().find_map(|row| row.strip_prefix("Round "));
    let digits = round.unwrap_or_default().split_whitespace().next();
    digits.unwrap_or("0").parse().unwrap_or(0)
}

/// Everything in the panel changes for so many seconds from now on.
async fn change(app: &mut Driver, seconds: usize) {
    app.until_editor().await;
    // Something may be left from typing.
    app.press("ctrl-a");
    app.press("backspace");
    app.type_in(&format!("/heavy.run {seconds}"));
    app.press("enter");
    let before = app.frame_now(|frame, cx| round(cx, frame));
    app.until_it("other rounds", |frame, cx| round(cx, frame) > before + 5)
        .await;
}

/// Waits until nothing changes any more.
async fn rest(app: &mut Driver) {
    let mut before = usize::MAX;
    loop {
        let now = app.frame_now(|frame, cx| round(cx, frame));
        if now == before {
            break println!("    after {now} rounds");
        }
        before = now;
        app.wait(Duration::from_secs(2)).await;
    }
}

#[derive(Clone, Copy)]
enum Place {
    Conversation,
    /// In there, too, but with a lot more on the way.
    Far,
    Panel,
}

/// Turns the wheel 100 times per second, in both directions. What asks for that is another thread, so
/// this also has the time in which the window was busy with something else.
async fn scroll(app: &mut Driver, what: &str, place: Place) {
    let stop = Instant::now() + Duration::from_secs(10);
    let (asked, mut asks) = unbounded_channel();
    let window = app.window(|window, _| desktop::handle(window) as isize);
    let wheel = thread::spawn(move || {
        while Instant::now() < stop {
            thread::sleep(Duration::from_millis(9));
            let _ = asked.send(Instant::now());
            // Without a message, the window doesn't know that somebody is there, and rests.
            windows::nudge(window);
        }
    });
    // One starts at its end, and the other one at its start.
    let (x, distance) = match place {
        Place::Conversation => (0.4, 90.0),
        Place::Far => (0.4, 900.0),
        Place::Panel => (0.87, -90.0),
    };
    let times = Times::default();
    let mut count = 0;
    while let Some(asked) = asks.recv().await {
        let is_first_way = count / 150 % 2 == 0;
        count += 1;
        let times = times.clone();
        app.window(|window, cx| {
            turn(
                window,
                x,
                if is_first_way { distance } else { -distance },
                cx,
            );
            after_paint(window, move || times.borrow_mut().push(asked.elapsed()));
        });
    }
    wheel.join().unwrap();
    // Back to where it was.
    app.window(|window, cx| turn(window, x, distance * -10_000.0, cx));
    app.wait(Duration::from_millis(200)).await;
    sum_up(&format!("scrolling, {what}"), times.take());
}

fn turn(window: &mut Window, x: f32, distance: f32, cx: &mut App) {
    let size = window.viewport_size();
    let event = ScrollEvent {
        position: point(size.width * x, size.height * 0.5),
        delta: ScrollDelta::Pixels(point(px(0.0), px(distance))),
        ..ScrollEvent::default()
    };
    window.dispatch_event(event.to_platform_input(), cx);
}

/// What it costs if nobody does anything.
async fn idle(app: &mut Driver, what: &str) {
    const TIME: Duration = Duration::from_secs(20);
    // The window goes on for a few seconds after the last thing has happened.
    app.wait(Duration::from_secs(10)).await;
    let host = host();
    let mut processes = vec![("the app".to_owned(), std::process::id())];
    processes.push(("the host".to_owned(), host));
    processes.extend(windows::children(host));
    let before: Vec<_> = processes.iter().map(|it| windows::used(it.1)).collect();
    app.wait(TIME).await;
    let mut all = 0;
    for ((name, process), before) in processes.into_iter().zip(before) {
        let after = windows::used(process);
        let share = (after.time - before.time).as_secs_f64() / TIME.as_secs_f64();
        let memory = after.memory / 1_000_000;
        all += memory;
        println!(
            "    idle, {what}: {name} needs {memory} MB and {:.1} % of a core",
            share * 100.0
        );
    }
    println!("    idle, {what}: {all} MB in all");
}
