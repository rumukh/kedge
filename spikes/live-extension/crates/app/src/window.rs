//! The measured process: the streaming window with the extension's panel beside the transcript.
//! It prints what happens and obeys commands on its input.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{BufRead as _, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use gpui_kit::{prelude::*, *};
use serde::{Deserialize, Serialize};
use spike_host::{Timeline, Update, now};
use spike_panel::PanelView;
use spike_protocol::ui::{Event, Panel};
use spike_protocol::{read, write};
use spike_window::SpikeWindow;

use crate::host::{ToApp, ToHost};

pub const STREAM: &str = "stream";
pub const PAUSE: &str = "pause";
pub const STATUS: &str = "status";
pub const PANEL: &str = "panel";
pub const PING: &str = "ping";
pub const CLICK: &str = "click";
pub const PLACE: &str = "place";
pub const FIELD: &str = "field";
pub const QUIT: &str = "quit";

pub struct Options {
    window: spike_window::Options,
    file: PathBuf,
    /// Remember where the panel's controls are, for tests that click on them.
    track: bool,
}

impl Options {
    pub fn parse(mut arguments: impl Iterator<Item = String>) -> Result<Self> {
        let file = arguments.next().context("window needs a file")?.into();
        let mut window = spike_window::Options::default();
        let mut track = false;
        while let Some(name) = arguments.next() {
            let value = arguments
                .next()
                .with_context(|| format!("{name} needs a value"))?;
            match name.as_str() {
                "--pump" => window.pump = value.parse()?,
                "--priority" => window.priority = value.parse()?,
                "--rows" => window.rows = value.parse()?,
                "--track" => track = value == "on",
                _ => bail!("unknown option {name}"),
            }
        }
        Ok(Self {
            window,
            file,
            track,
        })
    }
}

/// A version that went live, from the file to the frame that first showed it.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Shown {
    pub version: u32,
    pub timeline: Timeline,
    /// When the window's process had read and checked it, in microseconds of system time.
    pub received: u64,
    /// When it was painted, and the number of the frame.
    pub painted: u64,
    pub frame: u32,
}

pub fn show(options: Options) -> Result<()> {
    let program = std::env::current_exe()?;
    let mut host = Command::new(program)
        .arg("host")
        .arg(&options.file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("starting the host")?;
    let mut output = host.stdout.take().context("no output")?;
    let mut input = host.stdin.take().context("no input")?;
    println!("host {}", host.id());

    // Reading and checking what arrives is work, so it happens before the UI thread hears of it.
    let (arrived, arrivals) = async_channel::unbounded();
    std::thread::spawn(move || {
        while let Ok(Some(message)) = read::<ToApp>(&mut output) {
            let arrival = match message {
                ToApp::Pong(number) => Arrival::Pong(number),
                ToApp::Update(Update::Show {
                    version,
                    panel,
                    timeline,
                }) => match Panel::parse(panel.get()) {
                    Ok(panel) => Arrival::Panel {
                        version,
                        panel: Box::new(panel),
                        timeline,
                        received: now(),
                    },
                    Err(error) => Arrival::Note(format!("problem {error}")),
                },
                ToApp::Update(other) => match serde_json::to_string(&other) {
                    Ok(json) => Arrival::Note(format!("update {json}")),
                    Err(error) => Arrival::Note(format!("problem {error}")),
                },
            };
            if arrived.send_blocking(arrival).is_err() {
                return;
            }
        }
        let _ = arrived.send_blocking(Arrival::Note("problem the host is gone".into()));
    });
    // The UI thread never waits for the host either.
    let (send, to_send) = std::sync::mpsc::channel::<ToHost>();
    std::thread::spawn(move || {
        for message in to_send {
            if write(&mut input, &message).is_err() {
                return;
            }
        }
    });

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::component::init(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            spike_window::open(options.window, cx, move |view, native, cx| {
                println!("window {native}");
                let panel = add_panel(&view, send.clone(), arrivals, cx);
                if options.track {
                    panel.update(cx, |panel, _| panel.track_places());
                }
                obey(view, panel, native, send, cx);
            });
        });
    Ok(())
}

enum Arrival {
    Panel {
        version: u32,
        panel: Box<Panel>,
        timeline: Option<Timeline>,
        received: u64,
    },
    Pong(u64),
    Note(String),
}

/// Keeps the panel's last picture. Typing and streaming don't draw it again.
struct SidePanel(Entity<PanelView>);

impl Render for SidePanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let style = StyleRefinement::default().size_full();
        div()
            .size_full()
            .child(AnyView::from(self.0.clone()).cached(style))
    }
}

fn add_panel(
    view: &Entity<SpikeWindow>,
    send: std::sync::mpsc::Sender<ToHost>,
    arrivals: async_channel::Receiver<Arrival>,
    cx: &mut App,
) -> Entity<PanelView> {
    // Versions that have arrived and wait for their first frame.
    let waiting: Rc<RefCell<HashMap<u32, (Timeline, u64)>>> = Rc::default();
    let painted = {
        let (waiting, view) = (Rc::clone(&waiting), view.downgrade());
        move |version: u32, cx: &mut App| {
            let Some((timeline, received)) = waiting.borrow_mut().remove(&version) else {
                return;
            };
            let Some(view) = view.upgrade() else { return };
            let frame = view.read(cx).frames();
            let shown = Shown {
                version,
                timeline,
                received,
                painted: now(),
                frame,
            };
            println!(
                "shown {}",
                serde_json::to_string(&shown).expect("plain numbers")
            );
        }
    };
    let panel = cx.new(|_| {
        let send = move |event: Event| {
            let _ = send.send(ToHost::Event(event));
        };
        PanelView::new(send, painted)
    });
    let side = cx.new(|cx: &mut Context<SidePanel>| {
        let view = view.downgrade();
        cx.observe(&panel, move |_, _, cx| {
            cx.notify();
            if let Some(view) = view.upgrade() {
                view.read(cx).content_changed();
            }
        })
        .detach();
        SidePanel(panel.clone())
    });
    view.update(cx, |view, cx| view.set_side_panel(Some(side.into()), cx));

    let target = panel.clone();
    cx.spawn(async move |cx| {
        while let Ok(arrival) = arrivals.recv().await {
            match arrival {
                Arrival::Panel {
                    version,
                    panel,
                    timeline,
                    received,
                } => {
                    if let Some(timeline) = timeline {
                        waiting.borrow_mut().insert(version, (timeline, received));
                    }
                    target.update(cx, |view, cx| view.show(version, *panel, cx));
                }
                Arrival::Pong(number) => println!("pong {number}"),
                Arrival::Note(note) => println!("{note}"),
            }
        }
    })
    .detach();
    panel
}

fn obey(
    view: Entity<SpikeWindow>,
    panel: Entity<PanelView>,
    native: isize,
    send: std::sync::mpsc::Sender<ToHost>,
    cx: &mut App,
) {
    let (sender, commands) = async_channel::unbounded();
    std::thread::spawn(move || {
        for line in BufReader::new(std::io::stdin())
            .lines()
            .map_while(Result::ok)
        {
            if sender.send_blocking(line).is_err() {
                return;
            }
        }
        // The runner is gone. Never leave the window behind, even if the UI thread hangs.
        let _ = sender.send_blocking(QUIT.into());
        std::thread::sleep(Duration::from_secs(3));
        std::process::exit(1);
    });
    let pings = Cell::new(0);
    cx.spawn(async move |cx| {
        while let Ok(command) = commands.recv().await {
            let (name, rest) = command.split_once(' ').unwrap_or((&command, ""));
            cx.update(|cx| match name {
                STREAM => view.update(cx, |view, cx| view.start_stream(cx)),
                PAUSE => view.update(cx, |view, _| view.stop_stream()),
                STATUS => {
                    let window = view.read(cx);
                    let (frames, typed) = (window.frames(), window.editor().read(cx).typed(cx));
                    let tokens = window.transcript().read(cx).tokens();
                    println!("status {frames} {typed} {tokens}");
                }
                PANEL => {
                    let panel = panel.read(cx);
                    let json = serde_json::to_string(panel.panel()).expect("plain data");
                    println!("panel {} {json}", panel.version());
                }
                PING => {
                    pings.set(pings.get() + 1);
                    let _ = send.send(ToHost::Ping(pings.get()));
                }
                // The same as a click on the button, for when it doesn't have to be a real one.
                CLICK => {
                    let _ = send.send(ToHost::Event(Event::Click { id: rest.into() }));
                }
                // The middle of a control, in physical pixels of the window.
                PLACE => match (panel.read(cx).place(rest), scale(native, cx)) {
                    (Some(place), Some(scale)) => {
                        let middle = place.center();
                        let x = (f32::from(middle.x) * scale) as i32;
                        let y = (f32::from(middle.y) * scale) as i32;
                        println!("place {x} {y}");
                    }
                    _ => println!("place none"),
                },
                FIELD => {
                    let text = panel.read(cx).field(rest, cx).unwrap_or_default();
                    println!("field {text}");
                }
                QUIT => cx.quit(),
                other => println!("problem unknown command {other}"),
            });
        }
    })
    .detach();
}

fn scale(native: isize, cx: &mut App) -> Option<f32> {
    cx.windows().into_iter().find_map(|window| {
        let scale = window.update(cx, |_, window, _| {
            (spike_window::native_handle(window).ok() == Some(native))
                .then(|| window.scale_factor())
        });
        scale.ok().flatten()
    })
}
