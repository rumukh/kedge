//! Hands and eyes for the desktop app.

use std::{
    cell::{Cell, RefCell},
    env,
    ffi::OsStr,
    ops::RangeInclusive,
    panic,
    path::{Path, PathBuf},
    process::{Child, Command},
    rc::Rc,
    sync::Mutex,
    time::{Duration, Instant},
};
#[cfg(windows)]
use std::{
    fmt::Write as _,
    sync::{Arc, mpsc},
    thread::JoinHandle,
};
#[cfg(not(target_os = "macos"))]
use std::{
    io::{Read as _, Seek as _, SeekFrom},
    process::Stdio,
    thread,
};

use ahp_types::state::{ChatState, ToolCallState, TurnState};
use gpui_kit::{
    AnyWindowHandle, App, AsyncApp, ElementId, Entity, ExternalPaths, FileDropEvent,
    Focusable as _, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, PlatformInput, Point, ScrollDelta, ScrollEvent, Window,
    component::WindowExt as _,
    point, px,
    test::{ElementSnapshot, TestEventExt as _, TestQueryExt as _, TestWindowExt as _},
};
use sepulkit_desktop::{
    program,
    view::{
        app::{self, Running, Start},
        commands::on_this_system,
        frame::Frame,
        hosts::Hosts,
        list::List,
        pane::Pane,
        viewer::Seen,
    },
    work::When,
};
use sepulkit_link::{client::HostProgram, place::Place};

use crate::{
    desktop,
    rig::{PATIENCE, Rig, calls, message},
};

/// In the environment of a process that plays a part.
pub const PART: &str = "SEPULKIT_TEST_PART";

/// The same for how large everything is on its screen. 1.5 stands for 150 %. All tests also run with
/// another scale.
pub const SCALE: &str = "SEPULKIT_SCALE";

/// The same for a whole part, see [`PATIENCE`].
const LONGEST_PART: Duration = Duration::from_secs(600);

pub type Test = (&'static str, fn());

/// In the environment: how many tests run at once. Without it, one runs after the other, and that's always so
/// on macOS, where all windows are on the same screen.
#[cfg(not(target_os = "macos"))]
const AT_ONCE: &str = "SEPULKIT_WINDOWS_AT_ONCE";

/// In the environment of a process that only runs the test with this name.
pub const ONE: &str = "SEPULKIT_TEST_ONE";

/// Runs all tests with one of the words in their names that it was started with. Without a word, it's all of
/// these tests, but not the ones that only run on request.
pub fn run_all(tests: &[&[Test]], on_request: &[Test]) {
    let words: Vec<String> = env::args()
        .skip(1)
        .filter(|word| !word.starts_with('-'))
        .collect();
    let is_wanted = |name: &str| words.iter().any(|word| name.contains(word));
    let mut wanted: Vec<&Test> = tests.iter().copied().flatten().collect();
    if !words.is_empty() {
        wanted.extend(on_request);
        wanted.retain(|(name, _)| is_wanted(name));
    }
    let failed = Mutex::new(Vec::new());
    let is_over = |name: &'static str, start: Instant, is_ok: bool, said: &str| {
        let result = if is_ok { "ok" } else { "FAILED" };
        let seconds = start.elapsed().as_secs_f32();
        println!("{said}test {name} ... {result} ({seconds:.1} s)");
        if !is_ok {
            failed.lock().unwrap().push(name);
        }
    };
    let one_by_one = || {
        for (name, test) in &wanted {
            let start = Instant::now();
            let is_ok = panic::catch_unwind(test).is_ok();
            is_over(name, start, is_ok, "");
        }
    };
    #[cfg(target_os = "macos")]
    one_by_one();
    #[cfg(not(target_os = "macos"))]
    match number(AT_ONCE) {
        None => one_by_one(),
        Some(count) => side_by_side(&wanted, count, &is_over),
    }
    let failed = failed.into_inner().unwrap();
    println!(
        "{} tests of the desktop app, {} failed: {failed:?}",
        wanted.len(),
        failed.len()
    );
    std::process::exit(i32::from(!failed.is_empty()));
}

/// Runs so many of them at once, each in a process of its own. `is_over` hears which one is over, when it began,
/// whether it has gone well, and what it has said.
#[cfg(not(target_os = "macos"))]
fn side_by_side(
    tests: &[&Test],
    count: u64,
    is_over: &(dyn Fn(&'static str, Instant, bool, &str) + Sync),
) {
    let waiting = Mutex::new(tests.iter());
    thread::scope(|scope| {
        for number in 0..count {
            let waiting = &waiting;
            scope.spawn(move || {
                let screen = Screen::new(number);
                loop {
                    let next = waiting.lock().unwrap().next();
                    let Some((name, _)) = next else { return };
                    let start = Instant::now();
                    let (is_ok, said) = run_apart(name, &screen);
                    is_over(name, start, is_ok, &said);
                }
            });
        }
    });
}

#[cfg(not(target_os = "macos"))]
fn run_apart(name: &str, screen: &Screen) -> (bool, String) {
    let mut said = tempfile::tempfile().unwrap();
    let mut command = Command::new(env::current_exe().unwrap());
    command.env(ONE, name).stdin(Stdio::null());
    command.stdout(said.try_clone().unwrap());
    command.stderr(said.try_clone().unwrap());
    screen.give_to(&mut command);
    let is_ok = command.status().unwrap().success();
    let mut text = Vec::new();
    said.seek(SeekFrom::Start(0)).unwrap();
    said.read_to_end(&mut text).unwrap();
    (is_ok, String::from_utf8_lossy(&text).into_owned())
}

/// Runs the test with this name.
pub fn run_one(name: &str, tests: &[&[Test]], on_request: &[Test]) {
    let mut all = tests.iter().copied().flatten().chain(on_request);
    let (_, test) = all.find(|(it, _)| *it == name).expect("it's one of these");
    test();
}

/// Where the windows of a test are, without those of any other one.
#[cfg(windows)]
struct Screen(u64);

#[cfg(windows)]
impl Screen {
    fn new(number: u64) -> Self {
        Self(number)
    }

    fn give_to(&self, command: &mut Command) {
        command.env(desktop::NUMBER, self.0.to_string());
    }
}

#[cfg(target_os = "linux")]
use desktop::Screen;

/// Another process that uses the app.
pub struct Part(Child);

/// The folder for pictures, if somebody wants to have some. They must never get into the repository,
/// so a path that isn't complete starts in the folder for temporary files, and nothing at all is no
/// path.
pub fn pictures() -> Option<PathBuf> {
    let folder = env::var_os("SEPULKIT_PICTURES").filter(|folder| !folder.is_empty())?;
    Some(Path::new(env!("CARGO_TARGET_TMPDIR")).join(folder))
}

impl Part {
    pub fn start(rig: &Rig, name: &str) -> Self {
        Self::start_with(rig, name, &[])
    }

    pub fn start_with(rig: &Rig, name: &str, variables: &[(&str, &OsStr)]) -> Self {
        let mut command = Command::new(env::current_exe().unwrap());
        command.envs(rig.environment()).env(PART, name);
        // The rig has one. If the app was faster and started another one, no test could end that.
        command.env("SEPULKIT_HOST", "nothing");
        command.envs(variables.iter().copied());
        // On Windows, the window comes to such a screen later, see `Driver::find_screen`.
        let given = variables.iter().find(|(name, _)| *name == SCALE);
        let scale = given.map(|(_, scale)| (*scale).to_owned());
        if let Some(scale) = scale.or_else(|| env::var_os(SCALE)) {
            command.env("GPUI_X11_SCALE_FACTOR", scale);
        }
        Self(command.spawn().unwrap())
    }

    /// Waits for its end.
    pub fn finish(self) {
        self.finish_within(LONGEST_PART);
    }

    pub fn finish_within(mut self, longest: Duration) {
        let start = Instant::now();
        let end = loop {
            if let Some(end) = self.0.try_wait().unwrap() {
                break end;
            }
            let has_time = start.elapsed() < longest;
            assert!(has_time, "a part of the test doesn't come to its end");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(end.success(), "a part of the test has failed: {end}");
    }

    /// The number of its process.
    pub fn id(&self) -> u32 {
        self.0.id()
    }

    /// Whether it has gone well, once it has come to its end.
    pub fn end(&mut self) -> Option<bool> {
        let end = self.0.try_wait().unwrap();
        end.map(|end| end.success())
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
    #[cfg(windows)]
    play_with(|window, _| desktop::activate(window), part);
    #[cfg(not(windows))]
    play_with(|window, cx| desktop::activate(window, cx), part);
}

/// The same where everybody can see it. The window takes the focus.
#[cfg(windows)]
pub fn play_on_screen(part: impl AsyncFnOnce(&mut Driver) + 'static) {
    play_with(|window, _| window.activate_window(), part);
}

/// What the app has written into its log.
pub fn log() -> String {
    let log = Place::from_env().unwrap().logs().join("desktop.log");
    std::fs::read_to_string(log).unwrap_or_default()
}

/// Says why a part of a test has failed, with the end of the app's log.
pub fn show_failure(problem: &panic::PanicHookInfo) {
    eprintln!("{problem}\n----- the end of the app's log -----");
    let log = log();
    // Next to the pictures, there's all of it.
    if let Some(folder) = pictures() {
        let part = env::var(PART).unwrap_or_default().replace('/', "-");
        let _ = std::fs::write(folder.join(format!("{part}.log")), &log);
    }
    let lines: Vec<&str> = log.lines().collect();
    for line in &lines[lines.len().saturating_sub(30)..] {
        eprintln!("{line}");
    }
}

fn play_with(
    activate: impl FnOnce(&mut Window, &mut App) + 'static,
    part: impl AsyncFnOnce(&mut Driver) + 'static,
) {
    let place = Place::from_env().unwrap();
    program::start_log(&place.logs());
    panic::set_hook(Box::new(|problem| {
        show_failure(problem);
        std::process::exit(101);
    }));
    let host = HostProgram::Host(env::var_os("SEPULKIT_HOST").unwrap().into());
    let start = Start {
        place,
        host: Some(host),
        is_test: true,
        changer: None,
        last: None,
    };
    let may_end = Rc::new(Cell::new(false));
    let driver_may = may_end.clone();
    let end = app::run(start, |running, cx| {
        cx.spawn(async move |cx| {
            let mut driver = Driver {
                frame: running.frame.clone(),
                running,
                cx: cx.clone(),
                patience: PATIENCE,
                may_end: driver_may,
            };
            driver.window(activate);
            driver.find_screen().await;
            part(&mut driver).await;
            // There's nothing where an icon should be, and nobody else would notice.
            let log = log();
            let blank = log.lines().find(|line| line.contains("renders blank"));
            assert_eq!(blank, None);
            driver.may_end.set(true);
            driver.press("ctrl-q");
        })
        .detach();
    });
    end.unwrap();
    assert!(may_end.get(), "the app has ended before its part was over");
}

/// A number from the environment.
pub fn number(name: &str) -> Option<u64> {
    env::var(name).ok()?.parse().ok()
}

/// With `SEPULKIT_TEST_TRACE`, a test says what it's doing.
pub fn trace(what: &str) {
    if env::var_os("SEPULKIT_TEST_TRACE").is_some() {
        eprintln!("- {what}");
    }
}

/// How long it took from a key until the window had painted.
pub type Times = Rc<RefCell<Vec<Duration>>>;

/// The first call for which the agent waits.
fn question(pane: &Pane, cx: &App) -> Option<String> {
    let turn = pane.state(cx)?.active_turn.as_ref()?;
    calls(&turn.response_parts).find_map(|call| match call {
        ToolCallState::PendingConfirmation(call) => Some(call.tool_call_id.clone()),
        _ => None,
    })
}

/// On a small screen, some of a dialog can only be seen after somebody has turned the wheel.
fn scroll_to(id: &ElementId, window: &mut Window, cx: &mut App) {
    /// No dialog is that long.
    const MOST: usize = 100;
    let mut has_gone_up = false;
    for _ in 0..MOST {
        let Some(target) = window.try_find(id.clone()) else {
            return;
        };
        // There can be another dialog below this one.
        let mut dialogs = window.find_all("surface").into_iter();
        let dialog = dialogs.find(|dialog| target.path().starts_with(dialog.path()));
        let Some(dialog) = dialog.map(|dialog| dialog.bounds()) else {
            return;
        };
        // From there on, everything is cut off.
        let is_below = target.bounds().center().y > dialog.bottom() - px(20.0);
        let is_there = target.visible() && !is_below;
        if is_there && !has_gone_up {
            return;
        }
        window.pointer_move(dialog.center(), None, cx);
        let turned = ScrollEvent {
            position: dialog.center(),
            delta: ScrollDelta::Lines(point(0.0, if is_below { -2.0 } else { 2.0 })),
            ..ScrollEvent::default()
        };
        window.dispatch_event(PlatformInput::Scroll(turned), cx);
        window.render_frame(cx);
        if is_there {
            // So far, there may only have been its lower edge.
            return;
        }
        has_gone_up = !is_below;
    }
}

/// Pictures of the window, one for each change that somebody could see. Their names are the
/// milliseconds since the first one.
#[cfg(windows)]
pub struct Recording {
    folder: PathBuf,
    start: Instant,
    /// What has happened when, one in each line.
    marks: RefCell<String>,
    frames: gpui_kit::Task<()>,
    writers: Vec<JoinHandle<()>>,
}

#[cfg(windows)]
impl Recording {
    pub fn mark(&self, what: &str) {
        let at = self.start.elapsed().as_millis();
        println!("{:7.1} s  {what}", at as f64 / 1000.0);
        writeln!(self.marks.borrow_mut(), "{at}\t{what}").unwrap();
        std::fs::write(self.folder.join("marks.txt"), &*self.marks.borrow()).unwrap();
    }

    /// Returns when all pictures are there.
    pub async fn finish(self, app: &Driver) {
        drop(self.frames);
        // It only ends once this thread has time for it.
        while !self.writers.iter().all(JoinHandle::is_finished) {
            app.wait(Duration::from_millis(10)).await;
        }
        for writer in self.writers {
            writer.join().unwrap();
        }
    }
}

pub struct Driver {
    pub frame: Entity<Frame>,
    running: Running,
    cx: AsyncApp,
    pub patience: Duration,
    /// Otherwise, it's a failure if the app ends.
    pub may_end: Rc<Cell<bool>>,
}

impl Driver {
    pub fn window<R>(&mut self, work: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        let window: AnyWindowHandle = self.running.window;
        let done = window.update(&mut self.cx, |_, window, cx| work(window, cx));
        done.expect("the window is open")
    }

    /// Goes to a screen with the scale that this part should have.
    async fn find_screen(&mut self) {
        let scale = env::var(SCALE).ok().filter(|_| !cfg!(target_os = "macos"));
        let Some(scale) = scale.map(|scale| scale.parse::<f32>().unwrap()) else {
            return;
        };
        #[cfg(windows)]
        self.window(|window, _| desktop::set_scale(window, scale));
        while self.window(|window, _| window.scale_factor()) != scale {
            self.wait(Duration::from_millis(5)).await;
        }
    }

    /// Fails if something is cut off at the sides of the window. If it's too long, people can scroll.
    #[cfg(not(target_os = "macos"))]
    pub fn assert_not_cut(&mut self, id: impl Into<ElementId>) {
        let id = id.into();
        self.window(|window, cx| {
            window.render_frame(cx);
            let (place, all) = (window.find(id.clone()).bounds(), window.viewport_size());
            let is_whole = place.left() >= px(0.0) && place.right() <= all.width;
            assert!(is_whole, "{id} is at {place:?} in a window with {all:?}");
        });
    }

    /// Fails if somebody would have to scroll to see it.
    pub fn assert_visible(&mut self, id: impl Into<ElementId>) {
        let id = id.into();
        self.window(|window, cx| {
            window.render_frame(cx);
            let is_visible = window.find(id.clone()).visible();
            assert!(is_visible, "{id} isn't on the screen");
        });
    }

    #[cfg(not(target_os = "macos"))]
    pub fn is_open(&mut self) -> bool {
        let window = self.running.window;
        window.update(&mut self.cx, |_, _, _| ()).is_ok()
    }

    /// Looks at the session on the screen.
    pub fn look<R>(&self, look: impl FnOnce(&Pane, &App) -> R) -> R {
        self.frame.read_with(&self.cx, |frame, cx| {
            let pane = frame.pane().expect("there's a session on the screen");
            look(pane.read(cx), cx)
        })
    }

    pub fn context(&self) -> &AsyncApp {
        &self.cx
    }

    pub fn frame_now<R>(&self, look: impl FnOnce(&Frame, &App) -> R) -> R {
        self.frame.read_with(&self.cx, |frame, cx| look(frame, cx))
    }

    pub fn list(&self) -> Entity<List> {
        self.frame_now(|frame, _| frame.list().clone())
    }

    pub fn hosts(&self) -> Entity<Hosts> {
        self.frame_now(|frame, _| frame.hosts().clone())
    }

    pub async fn wait(&self, time: Duration) {
        self.cx.background_executor().timer(time).await;
    }

    /// Waits until this finds something.
    pub async fn until<T>(&mut self, what: &str, look: impl Fn(&Frame, &App) -> Option<T>) -> T {
        let start = Instant::now();
        trace(&format!("waits for {what}"));
        loop {
            let found = self.frame.read_with(&self.cx, |frame, cx| look(frame, cx));
            if let Some(found) = found {
                return found;
            }
            if start.elapsed() > self.patience {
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

    /// Draws the window and looks at it, again and again, until `look` finds what it wants. Before that, it says
    /// what's missing.
    ///
    /// Without a graphics card, each of these pictures takes up to two processors, and the app comes before other
    /// programs. So two windows that never stop looking let nobody else get on, and that could be what they wait for:
    /// GitHub's computers with Windows have stood still for three minutes because of that. So there's always a longer
    /// rest in between.
    pub async fn until_drawn<T>(
        &mut self,
        look: impl Fn(&mut Window, &mut App) -> Result<T, String>,
    ) -> T {
        const LONGEST_REST: Duration = Duration::from_millis(200);
        let start = Instant::now();
        loop {
            let begun = Instant::now();
            let found = self.window(|window, cx| {
                window.render_frame(cx);
                look(window, cx)
            });
            match found {
                Ok(found) => return found,
                Err(problem) if start.elapsed() > self.patience => {
                    self.picture("trouble");
                    panic!("{problem}");
                }
                Err(_) => self.wait(LONGEST_REST.min(begun.elapsed() * 10)).await,
            }
        }
    }

    /// Waits until the window shows something with this name that's as it should be. `problem` says what it is like
    /// before that.
    async fn until_shown(
        &mut self,
        id: ElementId,
        problem: &str,
        is_right: impl Fn(&ElementSnapshot) -> bool,
    ) {
        self.until_drawn(|window, _| match window.try_find(id.clone()) {
            Some(it) if is_right(&it) => Ok(()),
            Some(_) => Err(format!("{id} {problem}")),
            None => Err(format!("there was no {id}")),
        })
        .await;
    }

    /// Waits until so many images of the conversation are on the screen, and can be seen.
    pub async fn until_images(&mut self, count: usize) {
        let frame = self.frame.clone();
        self.until_drawn(|_, cx| {
            let pane = frame.read(cx).pane().expect("a session").read(cx);
            let transcript = pane.transcript().cloned().expect("a conversation");
            match transcript.update(cx, |it, cx| it.images_on_screen(cx)) {
                found if found == (count, count) => Ok(()),
                found => Err(format!("{found:?} instead of {count} images")),
            }
        })
        .await;
    }

    /// The same for all that are there, if there are any.
    #[cfg(windows)]
    pub async fn until_all_images(&mut self) {
        let start = Instant::now();
        let transcript = self.look(|pane, _| pane.transcript().cloned());
        let transcript = transcript.expect("a conversation");
        loop {
            let found = transcript.update(&mut self.cx, |it, cx| it.images_on_screen(cx));
            if found.0 == found.1 {
                return;
            }
            assert!(start.elapsed() < self.patience, "{found:?} images");
            self.wait(Duration::from_millis(1)).await;
        }
    }

    /// Waits until all of an image is there, over the whole window.
    pub async fn until_large_image(&mut self) -> Seen {
        let frame = self.frame.clone();
        self.until_drawn(|window, cx| {
            let viewer = frame.read(cx).open_viewer();
            match viewer.map(|it| it.read(cx).seen(window, cx)) {
                Some(seen) if seen.is_whole => Ok(seen),
                seen => Err(format!("{seen:?}")),
            }
        })
        .await
    }

    /// Waits until the window shows something with this name.
    pub async fn until_there(&mut self, id: impl Into<ElementId>) {
        self.until_shown(id.into(), "", |_| true).await;
    }

    pub async fn until_gone(&mut self, id: impl Into<ElementId>) {
        let id = id.into();
        self.until_drawn(|window, _| match window.try_find(id.clone()) {
            Some(_) => Err(format!("{id} doesn't go away")),
            None => Ok(()),
        })
        .await;
    }

    /// Some buttons only count after a pause.
    pub async fn until_enabled(&mut self, id: impl Into<ElementId>) {
        let is_enabled = |it: &ElementSnapshot| it.disabled() != Some(true);
        self.until_shown(id.into(), "never counts", is_enabled)
            .await;
    }

    /// Waits until it has the keys.
    pub async fn until_focused(&mut self, id: impl Into<ElementId>) {
        let has_focus = |it: &ElementSnapshot| it.focused() == Some(true);
        self.until_shown(id.into(), "has no focus", has_focus).await;
    }

    /// What a screen reader would say about it.
    pub fn label(&mut self, id: impl Into<ElementId>) -> String {
        self.window(|window, cx| {
            window.render_frame(cx);
            let label = window.find(id).label().map(str::to_owned);
            label.expect("it has a label")
        })
    }

    /// What the question with this title says below that.
    pub fn question(&mut self, title: &str) -> String {
        self.window(|window, cx| {
            window.render_frame(cx);
            let question = window.find_by_label(title);
            let text = question.description().map(str::to_owned);
            text.expect("it says more than that")
        })
    }

    pub async fn until_label(&mut self, id: impl Into<ElementId>, label: &str) {
        let problem = format!("doesn't say {label:?}");
        self.until_shown(id.into(), &problem, |it| it.label() == Some(label))
            .await;
    }

    pub fn is_there(&mut self, id: impl Into<ElementId>) -> bool {
        self.window(|window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_some()
        })
    }

    /// Waits until this one of several buttons is the chosen one.
    #[cfg(windows)]
    pub async fn until_chosen(&mut self, id: impl Into<ElementId>) {
        let is_chosen = |it: &ElementSnapshot| it.checked() == Some(true);
        self.until_shown(id.into(), "isn't chosen", is_chosen).await;
        // The page may still be opening.
        self.wait(Duration::from_millis(400)).await;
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
            if start.elapsed() > self.patience {
                self.picture("no-focus");
                panic!("the prompt doesn't get the focus");
            }
            self.wait(Duration::from_millis(5)).await;
        }
    }

    /// The user goes to another window. Returns when this one knows it.
    #[cfg(windows)]
    pub async fn leave(&mut self) {
        // It takes a moment until it knows that it has come to the front. If it heard of that only after
        // this, it would stay there.
        let start = Instant::now();
        while !self.window(|window, _| window.is_window_active()) {
            assert!(start.elapsed() < self.patience, "it isn't in front");
            self.wait(Duration::from_millis(2)).await;
        }
        self.window(|window, _| desktop::deactivate(window));
        while self.window(|window, _| window.is_window_active()) {
            self.wait(Duration::from_millis(2)).await;
        }
    }

    #[cfg(windows)]
    pub async fn come_back(&mut self) {
        self.window(|window, _| desktop::activate(window));
        while !self.window(|window, _| window.is_window_active()) {
            self.wait(Duration::from_millis(2)).await;
        }
    }

    /// Presses the keys of a command.
    pub fn press(&mut self, keys: &str) {
        self.press_exactly(&on_this_system(keys));
    }

    /// Presses keys that are the same on all systems.
    pub fn press_exactly(&mut self, keys: &str) {
        trace(&format!("presses {keys}"));
        self.window(|window, cx| window.press(keys, cx));
    }

    /// Holds them down for so long that Windows repeats them five times.
    pub fn hold(&mut self, keys: &str) {
        let keys = &on_this_system(keys);
        self.window(|window, cx| {
            window.key_down(keys, false, cx);
            for _ in 0..5 {
                window.key_down(keys, true, cx);
            }
            window.key_up(keys, cx);
        });
    }

    /// Presses a key and notes when the window has painted what comes of it.
    pub fn time(&mut self, keys: &'static str, times: &Times) {
        let times = times.clone();
        let keys = Keystroke::parse(keys).expect("a key");
        self.window(|window, cx| {
            let start = Instant::now();
            window.dispatch_keystroke(keys, cx);
            app::after_paint(window, move || times.borrow_mut().push(start.elapsed()));
        });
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

    /// The same, but the test doesn't paint anything before it. The app has to see to that itself.
    pub fn type_at_once(&mut self, text: &str) {
        self.window(|window, cx| {
            let os = cx.platform_info().os;
            for letter in text.chars() {
                let key = Keystroke::parse_with_os(&letter.to_string(), os);
                window.dispatch_keystroke(key.unwrap(), cx);
            }
        });
    }

    /// Sends a prompt that nobody has written. Writing a long script would take minutes.
    #[cfg_attr(not(windows), allow(dead_code, reason = "only for measuring"))]
    pub async fn send(&mut self, prompt: &str) {
        let hosts = self.hosts();
        let link = self.window(|_, cx| hosts.read(cx).here().link.clone());
        let chat = self.look(|pane, _| pane.chat.clone());
        let id = uuid::Uuid::now_v7().to_string();
        let message = message(prompt);
        let sent = link.prompt(&chat, &id, &message, When::Now);
        sent.await.unwrap();
    }

    /// Answers the question of the agent with the keyboard. Returns when the agent has the answer.
    pub async fn answer(&mut self, is_allowed: bool) {
        let keys = if is_allowed { "alt-y" } else { "alt-n" };
        self.answer_with(keys).await;
    }

    pub async fn answer_with(&mut self, keys: &str) {
        let question = self.look(question);
        assert!(question.is_some(), "the agent doesn't ask anything");
        let start = Instant::now();
        loop {
            let has_time = start.elapsed() < self.patience;
            assert!(has_time, "the agent doesn't get the answer");
            // The keys don't count at once, so that nobody presses them by mistake. And if one of
            // them comes again too soon, it could have been held down.
            self.wait(Duration::from_millis(1_300)).await;
            self.press(keys);
            for _ in 0..100 {
                if self.look(self::question) != question {
                    return;
                }
                self.wait(Duration::from_millis(10)).await;
            }
        }
    }

    /// Some buttons are only there while the mouse is near them.
    pub fn hover(&mut self, id: impl Into<ElementId>) {
        self.window(|window, cx| {
            window.render_frame(cx);
            window.hover(id, cx);
        });
    }

    pub fn click(&mut self, id: impl Into<ElementId>) {
        let id = id.into();
        self.window(|window, cx| {
            window.render_frame(cx);
            scroll_to(&id, window, cx);
            window.click(id, cx);
        });
    }

    /// With keys such as Ctrl held down.
    pub fn click_with(&mut self, modifiers: Modifiers, id: impl Into<ElementId>) {
        self.window(|window, cx| {
            window.render_frame(cx);
            window.click_with_modifiers(id, modifiers, cx);
        });
    }

    /// The same by what it's called for people who can't see it.
    pub fn click_label(&mut self, label: &str) {
        // Nobody can click on something before it's there. What has just been drawn for the first
        // time only starts to listen after that.
        self.window(Window::render_frame);
        self.window(|window, cx| {
            let place = window.find_by_label(label).bounds().center();
            window.drag(place, place, cx);
        });
    }

    pub fn move_to(&mut self, position: Point<Pixels>) {
        let moved = MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers: Modifiers::default(),
        };
        self.window(|window, cx| {
            window.render_frame(cx);
            window.dispatch_event(PlatformInput::MouseMove(moved), cx);
        });
    }

    pub fn click_at(&mut self, position: Point<Pixels>, button: MouseButton, count: usize) {
        self.clicks(position, button, 1..=count);
    }

    /// The second click of two. The first one may have changed what's there.
    pub fn click_again(&mut self, id: impl Into<ElementId>) {
        let place = self.window(|window, cx| {
            window.render_frame(cx);
            window.find(id).bounds().center()
        });
        self.clicks(place, MouseButton::Left, 2..=2);
    }

    fn clicks(
        &mut self,
        position: Point<Pixels>,
        button: MouseButton,
        counts: RangeInclusive<usize>,
    ) {
        self.move_to(position);
        let modifiers = Modifiers::default();
        self.window(|window, cx| {
            for click_count in counts {
                let down = MouseDownEvent {
                    button,
                    position,
                    modifiers,
                    click_count,
                    first_mouse: false,
                };
                window.dispatch_event(PlatformInput::MouseDown(down), cx);
                window.render_frame(cx);
                let up = MouseUpEvent {
                    button,
                    position,
                    modifiers,
                    click_count,
                };
                window.dispatch_event(PlatformInput::MouseUp(up), cx);
            }
        });
    }

    /// Waits until the window asks something, or until it doesn't any more.
    pub async fn until_dialog(&mut self, is_there: bool) {
        let start = Instant::now();
        while self.window(|window, cx| window.has_active_dialog(cx)) != is_there {
            assert!(start.elapsed() < self.patience, "dialog: not {is_there}");
            self.wait(Duration::from_millis(5)).await;
        }
        // It moves for a moment.
        self.wait(Duration::from_millis(300)).await;
    }

    /// Waits until this is in the field with this label.
    pub async fn until_field(&mut self, label: &str, text: &str) {
        self.until_drawn(|window, _| match window.find_by_label(label).value() {
            Some(found) if found == text => Ok(()),
            found => Err(format!("{label} has {found:?} instead of {text:?}")),
        })
        .await;
    }

    /// Comes with files from somewhere else, and lets go of them at this place.
    pub fn drop_files(&mut self, files: &[PathBuf], place: impl FnOnce(&Window) -> Point<Pixels>) {
        trace("drops files");
        self.window(|window, cx| {
            window.render_frame(cx);
            let position = place(window);
            let paths = ExternalPaths(files.iter().cloned().collect());
            for event in [
                FileDropEvent::Entered { position, paths },
                FileDropEvent::Pending { position },
                FileDropEvent::Submit { position },
            ] {
                window.dispatch_event(PlatformInput::FileDrop(event), cx);
                window.render_frame(cx);
            }
        });
    }

    /// Opens the menu of something, and takes the entry at this place.
    pub async fn choose_in_menu(&mut self, id: impl Into<ElementId>, place: usize) {
        self.window(|window, cx| {
            window.render_frame(cx);
            window.right_click(id, cx);
        });
        self.wait(Duration::from_millis(300)).await;
        self.picture("menu");
        for _ in 0..=place {
            self.press("down");
        }
        self.press("enter");
    }

    /// Takes pictures of everything that changes from now on, in a folder that it empties first.
    #[cfg(windows)]
    pub fn record(&mut self, folder: &Path) -> Recording {
        use image::{ExtendedColorType, RgbaImage, save_buffer};
        const PAUSE: Duration = Duration::from_millis(66);
        let _ = std::fs::remove_dir_all(folder);
        std::fs::create_dir_all(folder).unwrap();
        // If the disk doesn't keep up, the window waits. Pictures need a lot of memory.
        let (pictures, taken) = mpsc::sync_channel::<(u128, Arc<RgbaImage>)>(12);
        let taken = Arc::new(Mutex::new(taken));
        let writers = (0..3).map(|_| {
            let (taken, folder) = (taken.clone(), folder.to_owned());
            thread::spawn(move || {
                loop {
                    let next = taken.lock().unwrap().recv();
                    let Ok((at, picture)) = next else { return };
                    let file = folder.join(format!("{at:07}.png"));
                    let (width, height) = picture.dimensions();
                    save_buffer(file, &picture, width, height, ExtendedColorType::Rgba8).unwrap();
                }
            })
        });
        let (writers, window, start) = (writers.collect(), self.running.window, Instant::now());
        let frames = self.cx.spawn(async move |cx| {
            let (mut last, mut next) = (None, start);
            loop {
                let at = start.elapsed().as_millis();
                let picture = window.update(cx, |_, window, cx| {
                    window.draw(cx).clear(cx);
                    window.render_to_image()
                });
                let Ok(Ok(picture)) = picture else { return };
                let picture = Arc::new(picture);
                if last.as_ref() != Some(&picture) {
                    pictures.send((at, picture.clone())).unwrap();
                    last = Some(picture);
                }
                next += PAUSE;
                // Everything else needs time, too.
                let soon = Instant::now() + PAUSE / 3;
                next = next.max(soon);
                let pause = next.saturating_duration_since(Instant::now());
                cx.background_executor().timer(pause).await;
            }
        });
        Recording {
            folder: folder.to_owned(),
            start,
            marks: RefCell::default(),
            frames,
            writers,
        }
    }

    /// For people who want to see what a test sees.
    pub fn picture(&mut self, name: &str) {
        let Some(folder) = pictures() else {
            return;
        };
        let part = env::var(PART).unwrap().replace(['/', ':'], "-");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(format!("{part}-{name}.png"));
        #[cfg(not(windows))]
        desktop::picture(&path);
        #[cfg(windows)]
        {
            let picture = self.window(|window, cx| {
                window.draw(cx).clear(cx);
                window.render_to_image()
            });
            picture.unwrap().save(path).unwrap();
        }
    }
}
