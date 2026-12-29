//! The start of the app.
//!
//! GPUI keeps the UI thread busy for a few hundred milliseconds while it starts, most of them in
//! the graphics driver. In the meantime, other threads connect to the host and read everything
//! that the window needs.

use std::{
    cell::{Cell, RefCell},
    env, io,
    path::PathBuf,
    rc::Rc,
    thread,
    time::Duration,
};

use gpui_kit::{
    App, AppContext as _, AsyncApp, Bounds, Entity, QuitMode, Size, TitlebarOptions, Window,
    WindowBounds, WindowDecorations, WindowOptions, point, px, size,
};
use sepulkit_link::{
    client::{HostProgram, Options, Patience, Target},
    place::Place,
    remote::known::Known,
};
use tokio::sync::mpsc::unbounded_channel;

use super::{
    frame::{self, Frame},
    hosts::{Changed, Hosts, Reach},
    icon::Pictures,
    look::Fonts,
    next::{Changer, Here, Starts, tell_that_it_works},
    rest, system,
};
use crate::{
    devices,
    host::{Host, News},
    key::HostId,
    link::{Engine, Link, wait_for},
    settings::Settings,
    single::{self, Shown},
    store::{self, Loaded, Store},
};

/// What Windows calls the app. All versions are the same one.
const APP_ID: &str = "Sepulkit.Desktop";

/// The size of the window when the app is started for the first time.
const FIRST_SIZE: (f32, f32) = (1_280.0, 860.0);
const SMALLEST_SIZE: (f32, f32) = (560.0, 400.0);

/// At the end, everything is written within a moment. If the disk doesn't answer for so long, it
/// never will.
const LONGEST_END: Duration = Duration::from_secs(5);

/// What the app needs to know before it starts.
pub struct Start {
    pub place: Place,
    /// `None` only waits for a host that somebody else starts.
    pub host: Option<HostProgram>,
    /// Keeps it away from whoever is using the computer in the meantime, see
    /// [`IsTest`](super::IsTest).
    pub is_test: bool,
    /// Without it, the app stays the version that it is.
    pub changer: Option<Changer>,
    /// Where the app listens whose place this one takes, see [`Changer::take_over`].
    pub last: Option<PathBuf>,
}

/// Everything that belongs to a running app.
#[derive(Clone)]
pub struct Running {
    pub hosts: Entity<Hosts>,
    pub frame: Entity<Frame>,
    pub window: gpui_kit::AnyWindowHandle,
}

/// Runs until the user closes the window. `then` is called once it's there.
pub fn run(start: Start, then: impl FnOnce(Running, &mut AsyncApp) + 'static) -> io::Result<()> {
    system::mark_start("app");
    system::raise_priority();
    rest::install();
    let Start {
        place,
        host,
        is_test,
        changer,
        last,
    } = start;
    let folder = folder(&place);
    let paired = Known::new(&place.folder);
    let memories = folder.join("devices");
    // Until then, everything belongs to the last app, and nobody should see this one.
    let is_later = last.is_some();
    let reading = {
        let (folder, paired) = (folder.clone(), paired.clone());
        let read = if is_later { store::look } else { store::load };
        let is_back = changer.as_ref().is_some_and(|it| it.without.is_some());
        thread::spawn(move || {
            if is_back {
                // Another version has crashed, and this one isn't to blame.
                store::forget_starts(&folder);
            }
            // If the list can't be read, whoever watches it says why.
            (read(&folder), Fonts::find(), paired.list().ok())
        })
    };
    let engine = Engine::start()?;
    let starts = Starts::new(engine.handle(), &place.pipe);
    if !is_later {
        starts.listen();
    }
    let store = Store::new(folder)?;
    store.hold(is_later);
    let connector = engine.connector();
    let reach = Reach {
        connector: connector.clone(),
        folder: place.folder.clone(),
        memories: memories.clone(),
        store: store.clone(),
    };
    let to_host = Options {
        to: Target::Here { place, host },
        name: "sepulkit-desktop".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        patience: Patience::HERE,
    };
    let (link, updates) = connector.connect(to_host, None);
    let application = gpui_kit::application()
        .with_assets(Pictures)
        .with_quit_mode(QuitMode::LastWindowClosed);
    system::mark_start("GPUI's platform");
    let (writer, at_the_end) = (store.clone(), store.clone());
    let (door, lock) = (starts.clone(), changer.as_ref().map(|it| it.lock.clone()));
    let failed = Rc::new(RefCell::new(None));
    let problem = failed.clone();
    let here = changer.as_ref().map(|changer| Here {
        versioned: changer.versioned.clone(),
        runtime: engine.handle(),
    });
    application.run(move |cx| {
        system::mark_start("GPUI");
        let (mut loaded, fonts, devices) = reading.join().unwrap_or_else(|_| {
            // It has already written into the log why.
            (Loaded::default(), Fonts::find(), None)
        });
        frame::be_careful(&mut loaded, &store);
        super::init(loaded.settings.clone(), fonts, is_test, cx);
        system::mark_start("gpui-kit");
        if cfg!(target_os = "macos") {
            // There, the end of the app is the end of the process, so nothing comes after `run`.
            // GPUI only gives what this returns a moment. So it waits right here.
            cx.on_app_quit(move |_| {
                finish(&at_the_end);
                async {}
            })
            .detach();
        }
        cx.set_global(store);
        if let Some(here) = here {
            cx.set_global(here);
        }
        let closing = starts.clone();
        cx.on_window_closed(move |cx, _| {
            if cx.windows().is_empty() {
                tracing::info!("the window is closed");
                closing.shown().has_gone();
            }
        })
        .detach();
        let hosts = cx.new(|_| Hosts::new(Host::new(HostId::here(), link)));
        hosts.update(cx, |hosts, cx| {
            hosts.follow(HostId::here(), updates, cx);
            hosts.set_reach(reach);
            hosts.set_devices(devices.as_deref().unwrap_or_default(), cx);
        });
        let (news, mut heard) = unbounded_channel();
        connector.spawn(devices::watch(paired, devices, memories, news));
        let known_hosts = hosts.downgrade();
        cx.spawn(async move |cx| {
            while let Some(devices) = heard.recv().await {
                let _ = known_hosts.update(cx, |hosts, cx| hosts.set_devices(&devices, cx));
            }
        })
        .detach();
        if !is_test {
            cx.set_app_identity(APP_ID, "Sepulkit");
        }
        let then = async move |window: Result<Running, String>, cx: &mut AsyncApp| {
            // Before it waits for anything, because the user can close the window at any moment.
            if let Ok(running) = &window
                && !is_later
            {
                hear_of_other_starts(running, starts.shown(), is_test, cx);
            }
            if let (Some(changer), Ok(running)) = (&changer, &window) {
                say_what_starts_it(changer, running, cx).await;
            }
            let ready = match (window, &changer, last) {
                (Ok(running), Some(changer), Some(last)) => {
                    let taken = changer.take_over(&last, &running, &starts, cx).await;
                    taken.map(|()| running)
                }
                (window, ..) => window,
            };
            let running = match ready {
                Ok(running) => running,
                Err(problem) => {
                    failed.replace(Some(problem));
                    return cx.update(|cx| cx.quit());
                }
            };
            if cfg!(target_os = "macos") && !is_test {
                // Another program may have started it, and then macOS leaves it in the background.
                let show = |_, window: &mut Window, cx: &mut App| super::come_to_front(window, cx);
                let _ = running.window.update(cx, show);
            }
            if is_later {
                hear_of_other_starts(&running, starts.shown(), is_test, cx);
            }
            then(running.clone(), cx);
            let own = changer.as_ref().map(|it| it.versioned.own.name.clone());
            let works = {
                let running = running.clone();
                cx.spawn(async move |cx| tell_that_it_works(own, &running, cx).await)
            };
            match changer {
                // Nobody has tried yet whether one window can take the place of another elsewhere.
                Some(changer) if cfg!(windows) => {
                    changer.follow(running, starts, works, cx).await;
                }
                _ => works.detach(),
            }
        };
        open(hosts, loaded, !is_later, then, cx);
    });
    // The next app doesn't wait until this process is gone, because that can take Windows long. So
    // before it gets the folder, nobody comes to this one any more, and nothing writes in there. Some
    // of GPUI's threads still work.
    let _ = wait_for(LONGEST_END, door.stop());
    let is_saved = finish(&writer);
    writer.hold(true);
    engine.stop();
    if let Some(lock) = lock.filter(|_| is_saved)
        && let Err(error) = lock.let_go()
    {
        tracing::warn!("can't let go of the app's folder: {error}");
    }
    problem
        .take()
        .map_or(Ok(()), |it| Err(io::Error::other(it)))
}

/// The window is gone, and everything is given to the store. Now it goes to the disk. Returns
/// whether that has worked.
fn finish(store: &Store) -> bool {
    let is_saved = matches!(wait_for(LONGEST_END, store.written()), Some(Ok(())));
    if !is_saved {
        tracing::error!("not everything could be saved at the end");
    }
    is_saved
}

/// For whoever pins the window to the taskbar.
async fn say_what_starts_it(changer: &Changer, running: &Running, cx: &mut AsyncApp) {
    let versioned = changer.versioned.clone();
    let launcher = cx.background_spawn(async move { versioned.launcher() });
    let launcher = launcher.await;
    let number = running
        .window
        .update(cx, |_, window, _| system::number(window));
    if let Ok(Some(number)) = number
        && let Err(error) = system::set_program(number, APP_ID, &launcher)
    {
        tracing::warn!("can't say what starts this window: {error}");
    }
}

/// Shows the window when the user starts the app once more.
fn hear_of_other_starts(running: &Running, shown: &Shown, is_test: bool, cx: &AsyncApp) {
    let window = running.window;
    let (starts, mut started_again) = unbounded_channel::<single::Again>();
    shown.has_come(starts);
    cx.spawn(async move |cx| {
        while let Some(again) = started_again.recv().await {
            let show = |_, window: &mut Window, cx: &mut App| {
                if !is_test {
                    super::come_to_front(window, cx);
                }
            };
            if window.update(cx, show).is_ok() {
                let _ = again.send(());
            }
        }
    })
    .detach();
}

/// Finds out whether GPUI starts here and can draw the window, without a host. Nobody sees
/// anything of that, and nothing is saved.
pub fn check() -> Result<(), String> {
    let store = Store::new(env::temp_dir().join("sepulkit-check"));
    let store = store.map_err(|error| error.to_string())?;
    store.hold(true);
    let result = Rc::new(RefCell::new(None));
    let drawn = result.clone();
    gpui_kit::application()
        .with_assets(Pictures)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            super::init(Settings::default(), Fonts::find(), true, cx);
            cx.set_global(store);
            let host = Host::new(HostId::here(), Link::to_nowhere());
            let hosts = cx.new(|_| Hosts::new(host));
            let then = async move |window: Result<Running, String>, cx: &mut AsyncApp| {
                let draw = |_, window: &mut Window, cx: &mut App| window.draw(cx).clear(cx);
                drawn.replace(Some(window.and_then(|running| {
                    let draw = running.window.update(cx, draw);
                    draw.map_err(|error| error.to_string())
                })));
                cx.update(|cx| cx.quit());
            };
            open(hosts, Loaded::default(), false, then, cx);
        });
    let result = result.take();
    result.unwrap_or_else(|| Err("Its window never came.".into()))
}

/// Where the app keeps what only it knows.
pub fn folder(place: &Place) -> PathBuf {
    place.folder.join("desktop")
}

/// Calls this when what has just changed is on the window.
pub fn after_paint(window: &Window, then: impl FnOnce() + 'static) {
    window.on_next_frame(move |_, cx| {
        // This comes right before the frame is drawn, and tasks come right after it.
        cx.spawn(async move |_| then()).detach();
    });
}

/// Without `is_complete`, nobody sees it yet, and it isn't complete. `then` hears why there's no
/// window, too.
fn open(
    hosts: Entity<Hosts>,
    loaded: Loaded,
    is_complete: bool,
    then: impl AsyncFnOnce(Result<Running, String>, &mut AsyncApp) + 'static,
    cx: &mut App,
) {
    let options = WindowOptions {
        show: is_complete,
        focus: is_complete,
        window_bounds: Some(bounds(loaded.state.window, cx)),
        window_min_size: Some(size(px(SMALLEST_SIZE.0), px(SMALLEST_SIZE.1))),
        titlebar: Some(TitlebarOptions {
            title: Some("Sepulkit".into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        app_id: Some(APP_ID.into()),
        // Only Linux asks for this. The title bar has everything that a frame would have.
        window_decorations: Some(WindowDecorations::Client),
        ..WindowOptions::default()
    };
    let known = hosts.clone();
    let opening = gpui_kit::open_window(options, cx, move |window, cx| {
        system::mark_start("window");
        let frame = cx.new(|cx| Frame::new(hosts.clone(), window, cx));
        frame.update(cx, |frame, cx| match is_complete {
            true => frame.restore(loaded, window, cx),
            false => frame.prepare(&loaded, window, cx),
        });
        system::mark_start("everything in it");
        after_paint(window, || system::mark_start("first frame"));
        // The one that was on the screen when the user left.
        let is_first = Cell::new(true);
        let mark_chat = move |_, changed: &Changed, window: &mut Window, _: &mut App| {
            if matches!(changed.news, News::Opened(_)) && is_first.take() {
                after_paint(window, || system::mark_start("the first chat"));
            }
        };
        window.subscribe(&hosts, cx, mark_chat).detach();
        let closing = frame.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let is_ready = closing.update(cx, |frame, cx| frame.is_ready_to_close(window, cx));
            is_ready.unwrap_or(true)
        });
        frame
    });
    cx.spawn(async move |cx| {
        let opened = opening.await.map(|(window, frame)| Running {
            hosts: known,
            frame,
            window,
        });
        let opened = opened.map_err(|error| format!("The window doesn't open: {error:#}."));
        then(opened, cx).await;
    })
    .detach();
}

/// Where the window was the last time, if there's still a screen.
fn bounds(place: Option<store::Place>, cx: &App) -> WindowBounds {
    let displays: Vec<Bounds<_>> = cx.displays().iter().map(|it| it.bounds()).collect();
    let is_there = |place: &store::Place| {
        // The user has to be able to get hold of it.
        let handle = point(px(place.x + place.width / 2.0), px(place.y + 20.0));
        displays.iter().any(|display| display.contains(&handle))
    };
    match place.filter(is_there) {
        Some(place) => {
            let bounds = Bounds {
                origin: point(px(place.x), px(place.y)),
                size: size(px(place.width), px(place.height)),
            };
            match place.is_maximized {
                true => WindowBounds::Maximized(bounds),
                false => WindowBounds::Windowed(bounds),
            }
        }
        None => {
            let (width, height) = FIRST_SIZE;
            let size: Size<_> = size(px(width), px(height));
            WindowBounds::Windowed(Bounds::centered(None, size, cx))
        }
    }
}
