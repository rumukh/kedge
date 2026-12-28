//! The start of the app.
//!
//! GPUI keeps the UI thread busy for a few hundred milliseconds while it starts, most of them in
//! the graphics driver. In the meantime, other threads connect to the host and read everything
//! that the window needs.

use std::{cell::Cell, io, path::PathBuf, sync::Arc, thread, time::Duration};

use gpui_kit::{
    App, AppContext as _, AsyncApp, Bounds, Entity, QuitMode, Size, TitlebarOptions, Window,
    WindowBounds, WindowDecorations, WindowOptions, point, px, size,
};
use kedge_link::{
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
    rest, system,
};
use crate::{
    devices,
    host::{Host, News},
    key::HostId,
    link::Engine,
    single,
    store::{self, Loaded, Store},
};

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
    let folder = folder(&start.place);
    let paired = Known::new(&start.place.folder);
    let memories = folder.join("devices");
    let reading = {
        let (folder, paired) = (folder.clone(), paired.clone());
        // If the list can't be read, whoever watches it says why.
        thread::spawn(move || (store::load(&folder), Fonts::find(), paired.list().ok()))
    };
    let engine = Engine::start()?;
    let shown = Arc::new(single::Shown::new());
    let (pipe, known) = (start.place.pipe.clone(), shown.clone());
    engine.spawn(async move { single::listen(&pipe, &known).await });
    let connector = engine.connector();
    let reach = Reach {
        connector: connector.clone(),
        folder: start.place.folder.clone(),
        memories: memories.clone(),
    };
    let here = Options {
        to: Target::Here {
            place: start.place,
            host: start.host,
        },
        name: "kedge-desktop".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        patience: Patience::HERE,
    };
    let (link, updates) = connector.connect(here, None);
    let application = gpui_kit::application()
        .with_assets(Pictures)
        .with_quit_mode(QuitMode::LastWindowClosed);
    system::mark_start("GPUI's platform");
    let store = Store::new(folder)?;
    let (writer, last) = (store.clone(), store.clone());
    let is_test = start.is_test;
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
                finish(&last);
                async {}
            })
            .detach();
        }
        cx.set_global(store);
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
            cx.set_app_identity("Kedge.Desktop", "Kedge");
        }
        let then = move |running: Running, cx: &mut AsyncApp| {
            let window = running.window;
            if cfg!(target_os = "macos") && !is_test {
                // Another program may have started it, and then macOS leaves it in the background.
                let show = |_, window: &mut Window, cx: &mut App| super::come_to_front(window, cx);
                let _ = window.update(cx, show);
            }
            let (starts, mut started_again) = unbounded_channel::<single::Again>();
            let _ = shown.set(starts);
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
            then(running, cx);
        };
        open(hosts, loaded, then, cx);
    });
    finish(&writer);
    engine.stop();
    Ok(())
}

/// The window is gone, and everything is given to the store. Now it goes to the disk.
fn finish(store: &Store) {
    let written = store.written();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build();
    let Ok(runtime) = runtime else { return };
    let end = runtime.block_on(async { tokio::time::timeout(LONGEST_END, written).await });
    if end.is_err() {
        tracing::error!("not everything could be saved at the end");
    }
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

fn open(
    hosts: Entity<Hosts>,
    loaded: Loaded,
    then: impl FnOnce(Running, &mut AsyncApp) + 'static,
    cx: &mut App,
) {
    let options = WindowOptions {
        window_bounds: Some(bounds(loaded.state.window, cx)),
        window_min_size: Some(size(px(SMALLEST_SIZE.0), px(SMALLEST_SIZE.1))),
        titlebar: Some(TitlebarOptions {
            title: Some("Kedge".into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        app_id: Some("Kedge.Desktop".into()),
        // Only Linux asks for this. The title bar has everything that a frame would have.
        window_decorations: Some(WindowDecorations::Client),
        ..WindowOptions::default()
    };
    let known = hosts.clone();
    let opening = gpui_kit::open_window(options, cx, move |window, cx| {
        system::mark_start("window");
        let frame = cx.new(|cx| Frame::new(hosts.clone(), window, cx));
        frame.update(cx, |frame, cx| frame.restore(loaded, window, cx));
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
    cx.spawn(async move |cx| match opening.await {
        Ok((window, frame)) => {
            let hosts = known;
            let running = Running {
                hosts,
                frame,
                window,
            };
            then(running, cx);
        }
        Err(error) => {
            tracing::error!("can't open a window: {error:#}");
            cx.update(|cx| cx.quit());
        }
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
