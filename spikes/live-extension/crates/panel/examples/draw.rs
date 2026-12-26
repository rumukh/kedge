//! What panels cost the UI thread, in milliseconds for one drawing. The window stays hidden.
//! The costs and limits in `spike_protocol::ui` come from this.
//!
//!   cargo run --release -p spike-panel --example draw

use std::time::{Duration, Instant};

use gpui_kit::{prelude::*, *};
use spike_panel::PanelView;
use spike_protocol::ui::{Gap, Item, Node, Panel, Style, Tone};

const ROUNDS: usize = 15;
/// What the panel gets beside the transcript, in a window of 1280 by 1000.
const SIZE: (f32, f32) = (320., 960.);

/// Makes a panel for a version. Every version has other texts.
type Make = Box<dyn Fn(usize) -> Node>;

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::component::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(px(0.), px(0.)),
                    size: size(px(SIZE.0), px(SIZE.1)),
                })),
                focus: false,
                show: false,
                ..Default::default()
            };
            let opened = open_window(options, cx, |_, cx| {
                let panel = cx.new(|_| PanelView::new(|_| {}, |_, _| {}));
                cx.new(|_| Frame(panel))
            });
            cx.spawn(async move |cx| {
                let (window, frame) = opened.await.expect("a window");
                let view = cx.update(|cx| frame.read(cx).0.clone());
                println!(
                    "{:34} {:>15} {:>15} {:>15} {:>15}",
                    "fastest and median, ms", "new", "all changed", "same again", "scrolled"
                );
                for (name, make) in cases() {
                    let times = cx.update(|cx| measure(window, &view, &make, cx));
                    let json = serde_json::to_string(&Panel::new(String::new(), make(0)));
                    let allowed = Panel::parse(&json.expect("plain data")).is_ok();
                    println!(
                        "{name:34} {}   {}",
                        times.map(describe).join(" "),
                        if allowed { "" } else { "refused" }
                    );
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}

/// A list only draws the rows that fit, so it needs a height.
struct Frame(Entity<PanelView>);

impl Render for Frame {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (width, height) = SIZE;
        div().w(px(width)).h(px(height)).child(self.0.clone())
    }
}

fn measure(
    window: AnyWindowHandle,
    view: &Entity<PanelView>,
    make: &Make,
    cx: &mut App,
) -> [Vec<Duration>; 4] {
    let mut times: [Vec<Duration>; 4] = Default::default();
    window
        .update(cx, |_, window, cx| {
            let draw = |window: &mut Window, cx: &mut App| {
                let start = Instant::now();
                window.draw(cx).clear(cx);
                start.elapsed()
            };
            for round in 0..ROUNDS {
                show(view, column(Vec::new()), cx);
                draw(window, cx);
                show(view, make(round * 2), cx);
                times[0].push(draw(window, cx));
                show(view, make(round * 2 + 1), cx);
                times[1].push(draw(window, cx));
                view.update(cx, |_, cx| cx.notify());
                times[2].push(draw(window, cx));
                let wheel = ScrollEvent {
                    position: point(px(SIZE.0 / 2.), px(SIZE.1 / 2.)),
                    delta: ScrollDelta::Pixels(point(px(0.), px(-1500.))),
                    ..Default::default()
                };
                window.dispatch_event(PlatformInput::Scroll(wheel), cx);
                times[3].push(draw(window, cx));
            }
        })
        .expect("the window is open");
    times
}

fn show(view: &Entity<PanelView>, root: Node, cx: &mut App) {
    let panel = Panel::new(String::new(), root);
    view.update(cx, |view, cx| view.show(1, panel, cx));
}

fn describe(mut times: Vec<Duration>) -> String {
    times.sort();
    let ms = |time: Duration| time.as_secs_f64() * 1000.;
    format!("{:>7.2} {:>7.2}", ms(times[0]), ms(times[times.len() / 2]))
}

fn cases() -> Vec<(&'static str, Make)> {
    vec![
        ("nothing", Box::new(|_| column(Vec::new()))),
        ("100 texts", texts(100)),
        ("490 texts", texts(490)),
        ("a text of 2 KB", Box::new(|version| long_text(version, 2))),
        (
            "a text of 16 KB",
            Box::new(|version| long_text(version, 16)),
        ),
        (
            "a text of 63 KB",
            Box::new(|version| long_text(version, 63)),
        ),
        (
            "100 buttons",
            Box::new(|version| column((0..100).map(|id| button(id, version)).collect())),
        ),
        (
            "490 buttons",
            Box::new(|version| column((0..490).map(|id| button(id, version)).collect())),
        ),
        (
            "100 inputs",
            Box::new(|version| column((0..100).map(|id| input(id, version)).collect())),
        ),
        (
            "490 inputs",
            Box::new(|version| column((0..490).map(|id| input(id, version)).collect())),
        ),
        (
            "240 rows with one text",
            Box::new(|version| {
                let row_of_one = |id| row(vec![text(format!("Line {id} of version {version}"))]);
                column((0..240).map(row_of_one).collect())
            }),
        ),
        (
            "35 texts, each 13 columns deep",
            Box::new(|version| {
                let deep = |id| {
                    let inside = text(format!("Line {id} of version {version}"));
                    (0..13).fold(inside, |node, _| column(vec![node]))
                };
                column((0..35).map(deep).collect())
            }),
        ),
        ("most texts allowed", texts(80)),
        (
            "most buttons and rows allowed",
            Box::new(|version| {
                let buttons = (0..51).map(|id| button(id, version)).collect();
                let rows = list_of(5000, |id, version| {
                    let part = |part| button(id * 10 + part + 1000, version);
                    (0..3).map(part).collect()
                });
                column(vec![row(buttons), rows(version)])
            }),
        ),
        (
            "most inputs and rows allowed",
            Box::new(|version| {
                let inputs = (0..15).map(|id| input(id, version)).collect();
                let rows = list_of(5000, |id, version| vec![input(id + 1000, version)]);
                column(vec![row(inputs), rows(version)])
            }),
        ),
        (
            "5000 rows with a text and a button",
            list_of(5000, |id, version| {
                vec![
                    text(format!("Row {id}, version {version}")),
                    button(id, version),
                ]
            }),
        ),
        (
            "2000 rows with 30 texts",
            list_of(2000, |id, version| {
                (0..30)
                    .map(|part| text(format!("{id} {part} {version}")))
                    .collect()
            }),
        ),
        (
            "1000 rows with 30 buttons",
            list_of(1000, |id, version| {
                (0..30)
                    .map(|part| button(id * 100 + part, version))
                    .collect()
            }),
        ),
        (
            "5000 rows with an input",
            list_of(5000, |id, version| vec![input(id, version)]),
        ),
        (
            "1000 rows with 2 KB of text",
            list_of(1000, |id, version| {
                vec![text(words(id * 31 + version, 2000))]
            }),
        ),
    ]
}

fn texts(count: usize) -> Make {
    Box::new(move |version| {
        let line = |line| text(format!("Line {line} of version {version}"));
        column((0..count).map(line).collect())
    })
}

fn long_text(version: usize, kilobytes: usize) -> Node {
    text(words(version, kilobytes << 10))
}

/// Text that is different for every seed.
fn words(seed: usize, length: usize) -> String {
    let choice = ["panel ", "extension ", "of ", "version ", "text ", "runs "];
    let mut words = String::new();
    let mut number = seed as u64;
    while words.len() < length {
        number = number
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        words += choice[(number >> 33) as usize % choice.len()];
    }
    words.truncate(length);
    words
}

fn list_of(count: usize, content: impl Fn(usize, usize) -> Vec<Node> + 'static) -> Make {
    Box::new(move |version| Node::List {
        id: "rows".into(),
        items: (0..count)
            .map(|id| Item {
                key: id.to_string(),
                content: Some(row(content(id, version))),
            })
            .collect::<Vec<_>>()
            .into(),
        empty: String::new(),
        selectable: true,
    })
}

fn column(children: Vec<Node>) -> Node {
    Node::Column {
        gap: Gap::Small,
        children,
    }
}

fn row(children: Vec<Node>) -> Node {
    Node::Row {
        gap: Gap::Small,
        children,
    }
}

fn text(value: String) -> Node {
    Node::Text {
        value,
        tone: Tone::Normal,
        style: Style::Body,
    }
}

fn button(id: usize, version: usize) -> Node {
    Node::Button {
        id: id.to_string(),
        label: format!("Open {id} {version}"),
        tone: Tone::Normal,
        disabled: false,
    }
}

fn input(id: usize, version: usize) -> Node {
    Node::Input {
        id: id.to_string(),
        label: format!("Name {id}"),
        value: Some(format!("Text {id} {version}")),
        placeholder: String::new(),
        disabled: false,
        edit: 0,
    }
}
