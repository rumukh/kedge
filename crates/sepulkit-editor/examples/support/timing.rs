//! Types into both editors and takes the time.

use std::time::{Duration, Instant};

use gpui_kit::{
    AnyView, AnyWindowHandle, AppContext as _, AsyncApp, Context, Entity, EntityInputHandler as _,
    Focusable as _, IntoElement, Keystroke, ParentElement as _, QuitMode, Render, Styled as _,
    Window, WindowOptions,
    component::input::{Textarea, TextareaState},
    div, px, size,
};
use sepulkit_editor::{Editor, Event, Prompt};

use crate::desktop;

const KEYS: usize = 400;
const HEAD: &str = "\
| | Sepulkit, median | p99 | longest | gpui-kit, median | p99 | longest |
|---|---|---|---|---|---|---|";

/// Like a prompt that somebody has written.
fn text(length: usize) -> String {
    let paragraph = "\
## What to do

The editor **saves** each draft, but `Store::open` reads the *old* one. Please:

1. Find out why, see https://example.org/issues/1
2. Fix it and add a test for it, because that must never happen again to anybody

```rust
let draft = store.draft(&session)?;
```

";
    paragraph.chars().cycle().take(length).collect()
}

fn line(length: usize) -> String {
    let words = "some words of a line that never ends because nobody has pressed enter ";
    words.chars().cycle().take(length).collect()
}

struct Case {
    name: &'static str,
    text: String,
    /// Where to type, in characters.
    at: Place,
}

#[derive(Clone, Copy)]
enum Place {
    Start,
    Middle,
    End,
}

fn cases() -> Vec<Case> {
    let case = |name, text, at| Case { name, text, at };
    vec![
        case("1,000 characters", text(1_000), Place::End),
        case(
            "100,000 characters, at the start",
            text(100_000),
            Place::Start,
        ),
        case(
            "100,000 characters, in the middle",
            text(100_000),
            Place::Middle,
        ),
        case("100,000 characters, at the end", text(100_000), Place::End),
        case(
            "One line of 100,000, at the start",
            line(100_000),
            Place::Start,
        ),
        case(
            "One line of 100,000, in the middle",
            line(100_000),
            Place::Middle,
        ),
        case("One line of 100,000, at the end", line(100_000), Place::End),
        case("A megabyte, in the middle", text(1_000_000), Place::Middle),
    ]
}

/// One of the two editors, with the app around it.
struct Host(AnyView);

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .child(self.0.clone())
    }
}

struct Kit(Entity<TextareaState>);

impl Render for Kit {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().p_3().child(Textarea::new(&self.0))
    }
}

#[derive(Clone)]
enum Subject {
    Sepulkit(Entity<Editor>),
    Kit(Entity<TextareaState>),
}

pub fn measure() {
    desktop::raise_priority();
    let application = gpui_kit::application().with_quit_mode(QuitMode::Explicit);
    application.run(|cx| {
        gpui_kit::init(cx);
        sepulkit_editor::init_for_tests(cx);
        cx.spawn(async move |cx| {
            println!("Milliseconds from a key press until the frame is ready, {KEYS} each:\n");
            println!("{HEAD}");
            let mut frames = Vec::new();
            for case in cases() {
                let sepulkit = typing(&case, true, cx).await;
                let kit = typing(&case, false, cx).await;
                println!("| {} | {} | {} |", case.name, sepulkit.keys, kit.keys);
                let frame = format!("| {} | {} | {} |", case.name, sepulkit.frames, kit.frames);
                frames.push(frame);
            }
            println!(
                "\nThe same for a frame in which the editor doesn't change, for example while"
            );
            println!("a reply streams:\n\n{HEAD}\n{}", frames.join("\n"));
            println!("\nMilliseconds until the frame after a paste of a megabyte is ready:\n");
            for is_sepulkit in [true, false] {
                let name = if is_sepulkit { "Sepulkit" } else { "gpui-kit" };
                for (what, text) in [("text", text(1_000_000)), ("one line", line(1_000_000))] {
                    let time = pasting(&text, is_sepulkit, cx).await;
                    println!("- {name}, {what}: {:.1}", time.as_secs_f64() * 1e3);
                }
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}

async fn open(is_sepulkit: bool, text: String, cx: &mut AsyncApp) -> (AnyWindowHandle, Subject) {
    desktop::assert_hidden();
    let opened = cx.update(|cx| {
        let options = WindowOptions {
            show: false,
            focus: false,
            ..WindowOptions::default()
        };
        cx.open_window(options, move |window, cx| {
            window.resize(size(px(900.), px(800.)));
            let (view, subject): (AnyView, _) = if is_sepulkit {
                let editor = cx.new(|cx| Editor::new(window, cx));
                // The app asks for the draft after each change.
                cx.subscribe(&editor, |editor, event: &Event, cx| {
                    if *event == Event::Changed {
                        std::hint::black_box(editor.read(cx).draft());
                    }
                })
                .detach();
                editor.update(cx, |editor, cx| {
                    editor.restore(Prompt::from(text.as_str()).into(), cx);
                });
                window.focus(&editor.focus_handle(cx), cx);
                (editor.clone().into(), Subject::Sepulkit(editor))
            } else {
                let state = cx.new(|cx| TextareaState::new(window, cx).auto_grow(3, 13));
                state.update(cx, |state, cx| {
                    state.set_value(text, window, cx);
                    state.focus(window, cx);
                });
                (cx.new(|_| Kit(state.clone())).into(), Subject::Kit(state))
            };
            let host = cx.new(|_| Host(view));
            HOSTED.with(|hosted| hosted.replace(Some(subject)));
            host
        })
    });
    let window = opened.await.expect("the window can be opened");
    let subject = HOSTED.with(|hosted| hosted.take());
    pause(cx, 300).await;
    (window.into(), subject.expect("the window was just built"))
}

thread_local! {
    /// The way out of the closure that builds the window.
    static HOSTED: std::cell::RefCell<Option<Subject>> = const { std::cell::RefCell::new(None) };
}

async fn pause(cx: &AsyncApp, milliseconds: u64) {
    let time = Duration::from_millis(milliseconds);
    cx.background_executor().timer(time).await;
}

impl Subject {
    fn insert(&self, at: Option<usize>, text: &str, window: &mut Window, cx: &mut gpui_kit::App) {
        let range = at.map(|at| at..at);
        match self {
            Self::Sepulkit(editor) => editor.update(cx, |editor, cx| {
                editor.replace_text_in_range(range, text, window, cx);
            }),
            Self::Kit(state) => state.update(cx, |state, cx| {
                state.replace_text_in_range(range, text, window, cx);
            }),
        }
    }
}

/// Each with median, p99 and the longest one.
struct Times {
    keys: String,
    frames: String,
}

async fn typing(case: &Case, is_sepulkit: bool, cx: &mut AsyncApp) -> Times {
    let (window, subject) = open(is_sepulkit, case.text.clone(), cx).await;
    // All characters are ASCII.
    let at = match case.at {
        Place::Start => 0,
        Place::Middle => case.text.len() / 2,
        Place::End => case.text.len(),
    };
    let _ = window.update(cx, |_, window, cx| {
        window.draw(cx).clear(cx);
        subject.insert(Some(at), "x", window, cx);
        window.draw(cx).clear(cx);
    });
    pause(cx, 1_000).await;

    let mut times = Vec::with_capacity(KEYS);
    for key in "faster than anybody can type ".chars().cycle().take(KEYS) {
        let time = window.update(cx, |_, window, cx| {
            let start = Instant::now();
            let keystroke = Keystroke {
                key: if key == ' ' {
                    "space".into()
                } else {
                    key.into()
                },
                key_char: Some(key.into()),
                ..Keystroke::default()
            };
            window.dispatch_keystroke(keystroke, cx);
            window.draw(cx).clear(cx);
            start.elapsed()
        });
        times.push(time.expect("the window is open"));
        pause(cx, 4).await;
    }
    let mut frames = Vec::with_capacity(KEYS);
    for _ in 0..KEYS {
        let time = window.update(cx, |_, window, cx| {
            let start = Instant::now();
            window.refresh();
            window.draw(cx).clear(cx);
            start.elapsed()
        });
        frames.push(time.expect("the window is open"));
        pause(cx, 4).await;
    }
    let _ = window.update(cx, |_, window, _| window.remove_window());
    Times {
        keys: summary(times),
        frames: summary(frames),
    }
}

fn summary(mut times: Vec<Duration>) -> String {
    times.sort();
    let show = |time: Duration| format!("{:.2}", time.as_secs_f64() * 1e3);
    let last = times.len() - 1;
    let [median, p99, longest] = [last / 2, last * 99 / 100, last].map(|at| show(times[at]));
    format!("{median} | {p99} | {longest}")
}

async fn pasting(text: &str, is_sepulkit: bool, cx: &mut AsyncApp) -> Duration {
    let (window, subject) = open(is_sepulkit, String::new(), cx).await;
    let mut times = Vec::new();
    for _ in 0..5 {
        let time = window.update(cx, |_, window, cx| {
            window.draw(cx).clear(cx);
            let start = Instant::now();
            subject.insert(None, text, window, cx);
            window.draw(cx).clear(cx);
            let time = start.elapsed();
            window.dispatch_keystroke(Keystroke::parse("ctrl-a").expect("it exists"), cx);
            window.dispatch_keystroke(Keystroke::parse("backspace").expect("it exists"), cx);
            time
        });
        times.push(time.expect("the window is open"));
        pause(cx, 200).await;
    }
    let _ = window.update(cx, |_, window, _| window.remove_window());
    times.sort();
    times[2]
}
