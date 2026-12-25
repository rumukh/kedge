//! The measured process. It prints its window handle, then obeys commands on its input.

use std::{io::BufRead as _, time::Duration};

use gpui_kit::{App, Entity, component};
use spike_window::{Options, SpikeWindow};

pub const STREAM: &str = "stream";
pub const PAUSE: &str = "pause";
pub const STATUS: &str = "status";
pub const QUIT: &str = "quit";

pub fn show(options: Options) {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            component::init(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            spike_window::open(options, cx, |view, native, cx| {
                println!("window {native}");
                obey(view, cx);
            });
        });
}

fn obey(view: Entity<SpikeWindow>, cx: &mut App) {
    let (sender, commands) = async_channel::unbounded();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if sender.send_blocking(line).is_err() {
                return;
            }
        }
        // The runner is gone. Never leave the window behind, even if the UI thread hangs.
        let _ = sender.send_blocking(QUIT.into());
        std::thread::sleep(Duration::from_secs(3));
        std::process::exit(1);
    });
    cx.spawn(async move |cx| {
        while let Ok(command) = commands.recv().await {
            cx.update(|cx| match command.as_str() {
                STREAM => view.update(cx, |view, cx| view.start_stream(cx)),
                PAUSE => view.update(cx, |view, _| view.stop_stream()),
                STATUS => {
                    let window = view.read(cx);
                    let transcript = window.transcript().read(cx);
                    println!(
                        "status {} {} {} {}",
                        window.frames(),
                        window.editor().read(cx).typed(cx),
                        transcript.tokens(),
                        transcript.row_count(),
                    );
                }
                QUIT => cx.quit(),
                other => eprintln!("unknown command {other}"),
            });
        }
    })
    .detach();
}
