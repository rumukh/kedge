//! The measured process. It prints its window handle, then obeys commands on its input.

use std::{io::BufRead as _, time::Duration};

use gpui_kit::{App, Entity, component};
use spike_measure::clock;
use spike_window::{Options, SpikeWindow};

pub const STEP: &str = "step";
pub const WINDOW: &str = "window";
pub const STREAM: &str = "stream";
pub const PAUSE: &str = "pause";
pub const STATUS: &str = "status";
pub const PAINTED: &str = "painted";
pub const COSTS: &str = "costs";
pub const STACKS: &str = "stacks";
pub const QUIT: &str = "quit";

pub fn show(options: Options) {
    let step = |name| println!("{STEP} {} {name}", clock::now());
    step("main runs");
    let app = gpui_kit::application().with_assets(gpui_kit::assets::Assets);
    let prepared = spike_window::prepare(&options);
    app.run(move |cx| {
        step("GPUI ready");
        component::init(cx);
        step("components ready");
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        spike_window::open_prepared(prepared, options, cx, move |view, native, cx| {
            step("window open");
            println!("{WINDOW} {native}");
            obey(view, cx);
        });
    });
}

fn obey(view: Entity<SpikeWindow>, cx: &mut App) {
    let ui_thread = spike_window::current_thread_id();
    let (sender, commands) = async_channel::unbounded();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if sender.send_blocking(line).is_err() {
                return;
            }
        }
        // The runner is gone. Never leave the window behind, even if the UI thread hangs.
        let _ = sender.send_blocking(QUIT.into());
        std::thread::sleep(Duration::from_secs(20));
        std::process::exit(1);
    });
    #[cfg(feature = "profiler")]
    let mut frame_costs = spike_window::costs::FrameCosts::start(cx);
    cx.spawn(async move |cx| {
        while let Ok(command) = commands.recv().await {
            cx.update(|cx| match command.as_str() {
                STREAM => view.update(cx, |view, cx| view.start_stream(cx)),
                PAUSE => view.update(cx, |view, _| view.stop_stream()),
                PAINTED => {
                    let window = view.read(cx);
                    let times = window
                        .painted()
                        .iter()
                        .map(i64::to_string)
                        .collect::<Vec<_>>();
                    println!("{PAINTED} {}", times.join(" "));
                }
                COSTS => {
                    #[cfg(feature = "profiler")]
                    for line in frame_costs.describe().lines() {
                        println!("cost {line}");
                    }
                    println!("costs-end");
                }
                STACKS => {
                    #[cfg(feature = "profiler")]
                    frame_costs.sample_stacks();
                }
                STATUS => {
                    let window = view.read(cx);
                    let transcript = window.transcript().read(cx);
                    println!(
                        "status {} {} {} {} {} {}",
                        window.frames(),
                        window.editor().read(cx).typed(cx),
                        transcript.tokens(),
                        transcript.row_count(),
                        transcript.row_renders(),
                        window.editor().read(cx).renders(),
                    );
                }
                QUIT => {
                    report_slow_exit(ui_thread);
                    cx.quit();
                }
                other => eprintln!("unknown command {other}"),
            });
        }
    })
    .detach();
}

/// Says so if this process is still running a while after it was told to quit. Prints nothing
/// if the hang is in Windows' own teardown, because that ends all other threads first.
fn report_slow_exit(ui_thread: u32) {
    std::thread::spawn(move || {
        for waited in [3, 6, 9] {
            std::thread::sleep(Duration::from_secs(3));
            eprintln!("still running {waited} s after quitting, UI thread {ui_thread}");
            #[cfg(feature = "profiler")]
            for name in spike_window::sampler::stack_of(ui_thread) {
                eprintln!("    {name}");
            }
        }
    });
}
