//! Measures typing on the real screen, up to the moment in which Windows shows the picture.
//!
//! **This opens a window on the screen and takes the focus.** So it only runs if
//! `KEDGE_ON_SCREEN` says for how many seconds, and never while somebody uses the computer:
//!
//! ```text
//! cargo build --release                 # in spikes/typing-streaming
//! KEDGE_ON_SCREEN=60 KEDGE_WATCH=path/to/typing-streaming \
//!     cargo test --release -p kedge-tests --test desktop -- on_screen
//! ```
//!
//! The program from the typing test holds a key down in this window and watches the screen. A strip
//! of black and white cells in the corner of the window says which key presses a picture has. All of
//! it ends early, and says why, if nobody could see the window: the computer is locked, the display
//! is off, or something else is in front.

use std::{
    cell::Cell,
    env,
    path::PathBuf,
    process::Command,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui_kit::{
    AppContext as _, Bounds, Context, IntoElement, Render, Styled as _, Subscription, Window,
    black, canvas, fill, point, px, size, white,
};
use kedge_desktop::{host::News, sessions::By, view::hosts::Changed};
use kedge_tests::script::{Call, Step, prompt};
use serde_json::json;

use crate::{
    desktop,
    driver::{Driver, Part, play_on_screen},
    marker::{CELL, HEIGHT, Marker},
    speed::{COUNT, write_sessions},
    tests::is_called,
    windows,
};

pub const ON_SCREEN: &str = "KEDGE_ON_SCREEN";

fn seconds() -> Option<u64> {
    env::var(ON_SCREEN).ok()?.parse().ok()
}

pub fn on_screen() {
    let seconds = seconds().expect("KEDGE_ON_SCREEN says for how many seconds");
    let (rig, _copilot) = write_sessions();
    rig.start_host();
    // Then the window isn't open any longer than it has to be, and the agent never asks.
    for command in ["import", "trust"] {
        assert!(rig.kedge(&[command]).status().unwrap().success());
    }
    windows::wake_display();
    if let Some(problem) = windows::screen_problem() {
        panic!("nothing can be measured, because {problem}");
    }
    println!("the window comes now and stays for about {seconds} seconds");
    Part::start(&rig, "on_screen").finish_within(Duration::from_secs(3_600));
}

/// Says which picture this is.
struct Strip {
    frames: Rc<Cell<u32>>,
    typed: u32,
    changes: u32,
    _subscriptions: [Subscription; 2],
}

impl Render for Strip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (frames, keys, tokens) = (self.frames.clone(), self.typed, self.changes);
        let paint = move |bounds: Bounds<_>, (), window: &mut Window, _: &mut _| {
            frames.set(frames.get() + 1);
            let frame = frames.get();
            let cells = Marker {
                frame,
                keys,
                tokens,
            }
            .cells();
            // Whole pixels, however large Windows shows everything.
            let cell = px(CELL as f32 / window.scale_factor());
            for (index, is_white) in cells.into_iter().enumerate() {
                let origin = bounds.origin + point(cell * index as f32, px(0.0));
                let color = if is_white { white() } else { black() };
                window.paint_quad(fill(Bounds::new(origin, size(cell, cell)), color));
            }
        };
        canvas(|_, _, _| (), paint)
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .h(px(HEIGHT as f32))
    }
}

/// An agent that's busy for this long: it writes, runs something, and writes again.
fn busy(seconds: u64) -> Vec<Step> {
    let words = "Some words of a reply that goes on for quite a while, with `code` in it. ";
    let piece = format!("{}\n\n", words.repeat(8)).repeat(12);
    let step = |number: u64| Step {
        say: format!("Part {number}\n\n{piece}"),
        pieces: 1_000,
        pause: 5,
        calls: vec![Call {
            tool: "run".into(),
            arguments: json!({ "id": format!("part-{number}"), "lines": 40 }),
        }],
        ..Step::default()
    };
    // Each takes at least 5 seconds. What's left over is stopped.
    (0..seconds / 5 + 6).map(step).collect()
}

pub fn play() {
    let seconds = seconds().unwrap();
    play_on_screen(async move |app: &mut Driver| {
        app.until_it("all sessions", |frame, cx| {
            frame.hosts().read(cx).here().sessions.iter().count() as u128 == COUNT
        })
        .await;
        let list = app.list();
        app.window(|_, cx| list.update(cx, |list, cx| list.group_by(By::Time, cx)));
        app.press("ctrl-k");
        app.write(&format!("Session {COUNT}"));
        app.press("enter");
        app.until_pane("the large session", |pane, cx| {
            is_called(pane, &format!("Session {COUNT}"), cx) && pane.state(cx).is_some()
        })
        .await;
        app.until_editor().await;
        app.send(&prompt("Write a lot", &busy(seconds))).await;
        app.until_chat("the reply", |chat| chat.active_turn.is_some())
            .await;

        let (editor, hosts, frame) = (
            app.look(|pane, _| pane.editor.clone()),
            app.hosts(),
            app.frame.clone(),
        );
        app.window(|_, cx| {
            let strip = cx.new(|cx| Strip {
                frames: Rc::default(),
                typed: 0,
                changes: 0,
                _subscriptions: [
                    cx.subscribe(&editor, |this: &mut Strip, _, event, cx| {
                        if let kedge_editor::Event::Changed = event {
                            this.typed += 1;
                            cx.notify();
                        }
                    }),
                    cx.subscribe(&hosts, |this, _, changed: &Changed, cx| {
                        if let News::Chat(_) = changed.news {
                            this.changes += 1;
                            cx.notify();
                        }
                    }),
                ],
            });
            frame.update(cx, |frame, cx| frame.set_overlay(strip.into(), cx));
        });
        app.wait(Duration::from_secs(2)).await;
        app.picture("strip");

        if let Some(watch) = env::var_os("KEDGE_WATCH") {
            let window = app.window(|window, _| desktop::handle(window) as isize);
            let out = env::var_os("KEDGE_PICTURES").map_or_else(env::temp_dir, PathBuf::from);
            let mut watch = Command::new(watch)
                .args(["watch", "--label", "Kedge", "--target"])
                .arg(format!("{window},{}", std::process::id()))
                .args(["--seconds", &seconds.to_string()])
                .arg("--out")
                .arg(out.join("on-screen.json"))
                .arg("--samples")
                .arg(out.join("on-screen.csv"))
                .spawn()
                .unwrap();
            let start = Instant::now();
            let end = loop {
                if let Some(end) = watch.try_wait().unwrap() {
                    break end;
                }
                if let Some(problem) = windows::window_problem(window as _) {
                    watch.kill().unwrap();
                    panic!("stopped after {:.0?}, because {problem}", start.elapsed());
                }
                assert!(start.elapsed() < Duration::from_secs(seconds + 60));
                app.wait(Duration::from_millis(100)).await;
            };
            assert!(end.success(), "{end}");
        } else {
            app.wait(Duration::from_secs(seconds)).await;
            app.picture("end");
        }
        assert!(
            app.look(|pane, cx| pane.state(cx).unwrap().active_turn.is_some()),
            "the reply was over too early"
        );
        app.press("ctrl-shift-backspace");
        app.until_chat("the end", |chat| chat.active_turn.is_none())
            .await;
    });
}
