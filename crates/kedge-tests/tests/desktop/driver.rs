//! Hands and eyes for the desktop app.

use std::{
    env, panic,
    path::PathBuf,
    process::{Child, Command},
    time::{Duration, Instant},
};

use ahp_types::state::{ChatState, TurnState};
use gpui_kit::{
    AnyWindowHandle, App, AsyncApp, Entity, Focusable as _, Window,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use kedge_desktop::view::{
    app::{self, Running, Start},
    frame::Frame,
    pane::Pane,
};
use kedge_link::{client::HostProgram, place::Place};

use crate::{desktop, rig::Rig};

/// In the environment of a process that plays a part.
pub const PART: &str = "KEDGE_TEST_PART";

/// Nothing takes this long, unless something is broken or the computer is very busy.
const PATIENCE: Duration = Duration::from_secs(60);

pub type Test = (&'static str, fn());

/// Runs all tests with one of these words in their names, one after the other.
pub fn run_all(tests: &[Test]) {
    let words: Vec<String> = env::args()
        .skip(1)
        .filter(|word| !word.starts_with('-'))
        .collect();
    let is_wanted = |name: &str| words.is_empty() || words.iter().any(|word| name.contains(word));
    let mut failed = Vec::new();
    let mut count = 0;
    for (name, test) in tests.iter().filter(|(name, _)| is_wanted(name)) {
        let start = Instant::now();
        count += 1;
        let is_ok = panic::catch_unwind(test).is_ok();
        let result = if is_ok { "ok" } else { "FAILED" };
        println!(
            "test {name} ... {result} ({:.1} s)",
            start.elapsed().as_secs_f32()
        );
        if !is_ok {
            failed.push(name);
        }
    }
    println!(
        "{count} tests of the desktop app, {} failed: {failed:?}",
        failed.len()
    );
    std::process::exit(i32::from(!failed.is_empty()));
}

/// Another process that uses the app.
pub struct Part(Child);

impl Part {
    pub fn start(rig: &Rig, name: &str) -> Self {
        let mut command = Command::new(env::current_exe().unwrap());
        command.envs(rig.environment()).env(PART, name);
        Self(command.spawn().unwrap())
    }

    /// Waits for its end.
    pub fn finish(mut self) {
        let end = self.0.wait().unwrap();
        assert!(end.success(), "a part of the test has failed: {end}");
    }

    /// Ends it without a warning, like a crash.
    pub fn kill(mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

/// Runs the app in this process while somebody does something with it.
pub fn play(part: impl AsyncFnOnce(&mut Driver) + 'static) {
    desktop::assert_hidden();
    panic::set_hook(Box::new(|problem| {
        eprintln!("{problem}");
        std::process::exit(101);
    }));
    let host = HostProgram {
        path: env::var_os("KEDGE_HOST").unwrap().into(),
        arguments: Vec::new(),
    };
    let start = Start {
        place: Place::from_env().unwrap(),
        host: Some(host),
        is_test: true,
    };
    let end = app::run(start, |running, cx| {
        cx.spawn(async move |cx| {
            let mut driver = Driver {
                frame: running.frame.clone(),
                running,
                cx: cx.clone(),
            };
            driver.window(|window, _| desktop::activate(window));
            part(&mut driver).await;
            driver.press("ctrl-q");
        })
        .detach();
    });
    end.unwrap();
}

pub struct Driver {
    pub frame: Entity<Frame>,
    running: Running,
    cx: AsyncApp,
}

impl Driver {
    pub fn window<R>(&mut self, work: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        let window: AnyWindowHandle = self.running.window;
        let done = window.update(&mut self.cx, |_, window, cx| work(window, cx));
        done.expect("the window is open")
    }

    pub async fn wait(&self, time: Duration) {
        self.cx.background_executor().timer(time).await;
    }

    /// Waits until this finds something.
    pub async fn until<T>(&mut self, what: &str, look: impl Fn(&Frame, &App) -> Option<T>) -> T {
        let start = Instant::now();
        loop {
            let found = self.frame.read_with(&self.cx, |frame, cx| look(frame, cx));
            if let Some(found) = found {
                return found;
            }
            if start.elapsed() > PATIENCE {
                self.picture("trouble");
                panic!("there was no {what}");
            }
            self.wait(Duration::from_millis(5)).await;
        }
    }

    /// The same for something that is either so or not.
    pub async fn until_it(&mut self, what: &str, look: impl Fn(&Frame, &App) -> bool) {
        self.until(what, |frame, cx| look(frame, cx).then_some(()))
            .await;
    }

    /// Waits until this is right for the session on the screen.
    pub async fn until_pane(&mut self, what: &str, look: impl Fn(&Pane, &App) -> bool) {
        self.until_it(what, |frame, cx| {
            frame.pane().is_some_and(|pane| look(pane.read(cx), cx))
        })
        .await;
    }

    /// Waits until this is right for the chat on the screen.
    pub async fn until_chat(&mut self, what: &str, look: impl Fn(&ChatState) -> bool) {
        self.until_pane(what, |pane, cx| pane.state(cx).is_some_and(&look))
            .await;
    }

    /// Waits until the agent has come to its end so many times.
    pub async fn until_turns(&mut self, count: usize) {
        self.until_chat("the end of a turn", |chat| {
            chat.active_turn.is_none()
                && chat.turns.len() == count
                && chat.turns.iter().all(|turn| turn.state != TurnState::Error)
        })
        .await;
    }

    /// Waits until the keys go to the prompt.
    pub async fn until_editor(&mut self) {
        let start = Instant::now();
        loop {
            let pane = self
                .frame
                .read_with(&self.cx, |frame, _| frame.pane().cloned());
            let is_there = self.window(|window, cx| {
                let editor = pane.map(|pane| pane.read(cx).editor.focus_handle(cx));
                editor.is_some_and(|editor| editor.is_focused(window))
            });
            if is_there {
                return;
            }
            assert!(
                start.elapsed() < PATIENCE,
                "the prompt doesn't get the focus"
            );
            self.wait(Duration::from_millis(5)).await;
        }
    }

    pub fn press(&mut self, keys: &str) {
        self.window(|window, cx| window.press(keys, cx));
    }

    /// All at once, as if it came from an input method.
    pub fn write(&mut self, text: &str) {
        self.window(|window, cx| window.input(text, cx));
    }

    /// One key after the other.
    pub fn type_in(&mut self, text: &str) {
        for letter in text.chars() {
            self.write(&letter.to_string());
        }
    }

    pub fn click(&mut self, id: &'static str) {
        self.window(|window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        });
    }

    pub fn has(&mut self, id: &'static str) -> bool {
        self.window(|window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_some()
        })
    }

    /// The names of all buttons on the screen.
    pub fn labels(&mut self) -> Vec<String> {
        self.window(|window, cx| {
            window.render_frame(cx);
            let elements = window.elements().into_iter();
            elements
                .filter_map(|element| element.label().map(|label| label.to_string()))
                .collect()
        })
    }

    /// For people who want to see what a test sees.
    pub fn picture(&mut self, name: &str) {
        let Some(folder) = env::var_os("KEDGE_PICTURES").map(PathBuf::from) else {
            return;
        };
        let picture = self.window(|window, cx| {
            window.draw(cx).clear(cx);
            window.render_to_image()
        });
        let part = env::var(PART).unwrap().replace(['/', ':'], "-");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(format!("{part}-{name}.png"));
        picture.unwrap().save(path).unwrap();
    }
}
