//! The window for the typing-while-streaming gate: a prompt editor below a long transcript, with
//! a simulated reply streaming in.
//!
//! [`open`] shows it without taking the focus. [`SpikeWindow::set_side_panel`] adds any view next
//! to the transcript. The window paints a [`spike_measure::marker`] strip in its top left corner,
//! which `spike-measure` reads back from the screen.

pub mod content;
#[cfg(feature = "profiler")]
pub mod costs;
mod editor;
mod present;
mod reuse;
#[cfg(feature = "profiler")]
pub mod sampler;
mod start;
mod transcript;

use std::{
    cell::{Cell, Ref, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use gpui_kit::{component::ActiveTheme as _, prelude::*, *};
use spike_measure::{
    clock,
    marker::{self, Marker},
};

pub use editor::{EditorKind, PromptEditor, Typed};
pub use present::{Change, PaintPump, Priority, PumpMode, current_thread_id, native_handle};
pub use start::{Prepared, prepare};
pub use transcript::{ContentChanged, Reuse, Transcript};

use content::{Piece, Reply, Row};

#[derive(Clone, Debug)]
pub struct Options {
    pub rows: usize,
    /// Position and size of the window: x, y, width, height.
    pub bounds: [f32; 4],
    /// The way around GPUI's starved presents, if any.
    pub pump: PumpMode,
    pub priority: Priority,
    pub reuse: Reuse,
    /// Characters after which a growing message continues in a new row. 0 never splits.
    pub split_after: usize,
    pub tokens_per_second: u32,
    /// How often streamed tokens are handed to the transcript.
    pub update_every: Duration,
    /// Shortest and longest streamed message in tokens.
    pub message_tokens: (usize, usize),
    pub editor: EditorKind,
    /// Characters already in the editor.
    pub prefill: usize,
    /// Empty the editor after this many typed characters. 0 keeps everything.
    pub clear_after: usize,
}

/// The settings that measured best.
impl Default for Options {
    fn default() -> Self {
        Self {
            rows: 20_000,
            bounds: [80., 80., 1280., 1000.],
            pump: PumpMode::after_any_change(),
            priority: Priority::Process,
            reuse: Reuse::default(),
            split_after: 1_500,
            tokens_per_second: 200,
            update_every: Duration::from_millis(16),
            message_tokens: (120, 900),
            editor: EditorKind::default(),
            prefill: 0,
            clear_after: 0,
        }
    }
}

pub struct SpikeWindow {
    options: Options,
    transcript: Entity<Transcript>,
    editor: Entity<PromptEditor>,
    side_panel: Option<AnyView>,
    /// When each frame was painted, in clock ticks.
    painted: Rc<RefCell<Vec<i64>>>,
    pump: Rc<PaintPump>,
    stream: Option<StreamSource>,
}

/// Opens the window and calls `ready` with its view and native handle.
///
/// The window isn't activated, stays above other windows and is drawn at the full rate although
/// it doesn't have the focus.
pub fn open(
    options: Options,
    cx: &mut App,
    ready: impl FnOnce(Entity<SpikeWindow>, isize, &mut App) + 'static,
) {
    open_prepared(prepare(&options), options, cx, ready);
}

/// The same with a head start: [`prepare`] was called before GPUI started.
pub fn open_prepared(
    prepared: Prepared,
    options: Options,
    cx: &mut App,
    ready: impl FnOnce(Entity<SpikeWindow>, isize, &mut App) + 'static,
) {
    let [x, y, width, height] = options.bounds.map(px);
    let window_options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(x, y),
            size: size(width, height),
        })),
        titlebar: Some(TitlebarOptions {
            title: Some("Kedge spike: typing while streaming".into()),
            ..Default::default()
        }),
        focus: false,
        // GPUI slows windows without the focus down to 30 frames per second.
        inactive_frame_interval: None,
        ..Default::default()
    };
    let handle = Rc::new(Cell::new(0));
    let opened = open_window(window_options, cx, {
        let handle = handle.clone();
        move |window, cx| {
            let native = native_handle(window).expect("a native window");
            present::keep_on_top(native).expect("the window was just opened");
            handle.set(native);
            let rows = prepared.rows.join().expect("the transcript is generated");
            cx.new(|cx| SpikeWindow::new(options, rows, native, window, cx))
        }
    });
    cx.spawn(async move |cx| {
        let (_, view) = opened.await.expect("the window opens");
        cx.update(|cx| ready(view, handle.get(), cx));
    })
    .detach();
}

impl SpikeWindow {
    fn new(
        options: Options,
        rows: Vec<Row>,
        native: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let transcript =
            cx.new(|cx| Transcript::new(rows, options.reuse, options.split_after, window, cx));
        let editor = cx.new(|cx| {
            let (prefill, clear_after) = (options.prefill, options.clear_after);
            PromptEditor::new(options.editor, prefill, clear_after, window, cx)
        });
        cx.observe_window_bounds(window, |this: &mut Self, _, cx| {
            this.editor.read(cx).height.forget();
        })
        .detach();
        cx.observe(&transcript, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&transcript, |this: &mut Self, _, _: &ContentChanged, _| {
            this.content_changed();
        })
        .detach();
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&editor, |this, _, _: &Typed, _| {
            this.pump.changed(Change::Typed)
        })
        .detach();
        let pump = Rc::new(PaintPump::start(native, options.pump));
        Self {
            options,
            transcript,
            editor,
            side_panel: None,
            painted: Rc::default(),
            pump,
            stream: None,
        }
    }

    pub fn transcript(&self) -> &Entity<Transcript> {
        &self.transcript
    }

    pub fn editor(&self) -> &Entity<PromptEditor> {
        &self.editor
    }

    /// Frames painted so far, whether or not they were presented.
    pub fn frames(&self) -> u32 {
        self.painted.borrow().len() as u32
    }

    /// When each frame was painted, in clock ticks, whether or not it was presented. The strip
    /// counts them from 1.
    pub fn painted(&self) -> Ref<'_, Vec<i64>> {
        self.painted.borrow()
    }

    /// Shows a view to the right of the transcript, or removes it.
    pub fn set_side_panel(&mut self, panel: Option<AnyView>, cx: &mut Context<Self>) {
        self.side_panel = panel;
        self.transcript
            .update(cx, |transcript, cx| transcript.width_changed(cx));
        cx.notify();
    }

    pub fn is_streaming(&self) -> bool {
        self.stream.is_some()
    }

    /// Call this when a view in the window has changed, such as the side panel, to get the change
    /// onto the screen without delay. The view still has to notify GPUI itself. The transcript and
    /// the editor do this on their own.
    pub fn content_changed(&self) {
        self.pump.changed(Change::Content);
    }

    pub fn start_stream(&mut self, cx: &mut Context<Self>) {
        let (sender, batches) = async_channel::unbounded::<Batch>();
        self.stream = Some(StreamSource::start(&self.options, sender));
        let transcript = self.transcript.downgrade();
        cx.spawn(async move |_, cx| {
            while let Ok(mut batch) = batches.recv().await {
                // Never fall behind: take everything that is already waiting.
                while let Ok(more) = batches.try_recv() {
                    batch.tokens += more.tokens;
                    batch.pieces.extend(more.pieces);
                }
                let received = transcript.update(cx, |transcript, cx| {
                    transcript.receive(batch.tokens, batch.pieces, cx)
                });
                if received.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn stop_stream(&mut self) {
        self.stream = None;
    }

    fn marker_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (view, painted, pump) = (cx.entity(), self.painted.clone(), self.pump.clone());
        // Cells are whole physical pixels, whatever the display's scaling.
        canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                painted.borrow_mut().push(clock::now());
                let this = view.read(cx);
                let content = Marker {
                    frame: painted.borrow().len() as u32,
                    keys: this.editor.read(cx).typed() as u32,
                    tokens: this.transcript.read(cx).tokens() as u32,
                };
                let cell = px(marker::CELL as f32 / window.scale_factor());
                for (ix, white) in content.cells().into_iter().enumerate() {
                    let origin = bounds.origin + point(cell * ix as f32, px(0.));
                    let color = if white { gpui_kit::white() } else { black() };
                    window.paint_quad(fill(Bounds::new(origin, size(cell, cell)), color));
                }
                pump.frame_drawn();
            },
        )
        .w_full()
        .h(px(marker::HEIGHT as f32))
        .flex_none()
    }
}

impl Render for SpikeWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let transcript = if self.options.reuse == Reuse::Transcript {
            let style = StyleRefinement::default().size_full();
            self.transcript.clone().cached(style).into_any_element()
        } else {
            self.transcript.clone().into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.marker_strip(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(div().flex_1().min_w_0().h_full().child(transcript))
                    .children(self.side_panel.clone().map(|panel| {
                        div()
                            .w(px(320.))
                            .h_full()
                            .border_l_1()
                            .border_color(cx.theme().border)
                            .child(panel)
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        self.editor
                            .read(cx)
                            .height
                            .clone()
                            .embed(self.editor.clone()),
                    ),
            )
    }
}

struct Batch {
    tokens: u64,
    pieces: Vec<Piece>,
}

/// Stands in for the connection to the host: a thread that delivers tokens at a steady rate, in
/// batches.
struct StreamSource {
    stop: Arc<AtomicBool>,
}

impl StreamSource {
    fn start(options: &Options, sender: async_channel::Sender<Batch>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (rate, every) = (f64::from(options.tokens_per_second), options.update_every);
        let mut reply = Reply::new(options.message_tokens.0, options.message_tokens.1);
        std::thread::Builder::new()
            .name("simulated stream".into())
            .spawn({
                let stop = stop.clone();
                move || {
                    // A busy PC must not hold up the test's input.
                    present::raise_thread_priority();
                    let started = Instant::now();
                    let (mut due, mut sent) = (every, 0);
                    while !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(due.saturating_sub(started.elapsed()));
                        #[cfg(feature = "profiler")]
                        costs::note("the simulated stream was late", started + due);
                        let total = (started.elapsed().as_secs_f64() * rate) as u64;
                        let tokens = total - sent;
                        if tokens > 0 {
                            let pieces = reply.take(tokens as usize);
                            if sender.try_send(Batch { tokens, pieces }).is_err() {
                                break;
                            }
                            sent = total;
                        }
                        due += every;
                    }
                }
            })
            .expect("a thread can be started");
        Self { stop }
    }
}

impl Drop for StreamSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
