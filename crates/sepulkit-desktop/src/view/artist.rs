//! Draws pictures of panels for the agents that write them.
//!
//! The host starts the app for that, beside the one that the user has. It has no window, so nobody
//! sees it, and it ends as soon as it has answered. The panels look as they would in the window of
//! this user, with their theme, their text size and their width.

use std::{
    cell::OnceCell,
    io::{self, Write as _},
    rc::Rc,
    time::Duration,
};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use gpui_kit::{
    AppContext as _, AsyncApp, Bounds, Point, WindowBounds, WindowOptions, component::Root, px,
    size,
};
use sepulkit_easel::Easel;
use sepulkit_link::{
    extensions::{
        parts::Part,
        pictures::{Draw, Drawn, read, write},
    },
    place::Place,
};
use sepulkit_panels::still::Still;

use super::{app, icon::Pictures, look::Fonts};
use crate::store;

/// So many pixels for one of GPUI's, because small letters should be easy to read.
const SCALE: f32 = 2.0;

/// The user sees about that much at once. More would only make the picture hard to read.
const HIGHEST: f32 = 1_000.0;

/// The same goes for its width, if the user has made the panels very wide.
const WIDEST: f32 = 600.0;
const NARROWEST: f32 = 300.0;

/// In bytes. Models refuse larger ones, and then a session is stuck. Only photos need so much.
const LARGEST: usize = 2_500_000;

/// Reads what to draw, and answers with the pictures.
pub fn run(place: &Place) -> io::Result<()> {
    let draw: Draw = read(&mut io::stdin().lock())?.ok_or(io::ErrorKind::UnexpectedEof)?;
    let loaded = store::look(&app::folder(place));
    let width = loaded.state.panels.width.clamp(NARROWEST, WIDEST);
    let (app, easel) = Easel::new(SCALE);
    app.with_assets(Pictures).run(move |cx| {
        super::init(loaded.settings, Fonts::find(), true, cx);
        cx.spawn(async move |cx| {
            let mut drawn = Drawn::default();
            for tree in &draw.trees {
                let picture = picture(tree.get(), width, &easel, cx).await;
                let picture = picture.unwrap_or_else(|problem| {
                    eprintln!("{problem}");
                    Vec::new()
                });
                drawn.pictures.push(BASE64_STANDARD.encode(picture));
            }
            // On macOS, nothing comes after the end of the app.
            let mut output = io::stdout().lock();
            if let Err(error) = write(&mut output, &drawn).and_then(|()| output.flush()) {
                eprintln!("{error}");
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    Ok(())
}

async fn picture(
    tree: &str,
    width: f32,
    easel: &Easel,
    cx: &mut AsyncApp,
) -> Result<Vec<u8>, String> {
    let part = Part::read(tree)?;
    let bounds = Bounds {
        origin: Point::default(),
        size: size(px(width), px(HIGHEST)),
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..WindowOptions::default()
    };
    let still = Rc::new(OnceCell::new());
    let shown = still.clone();
    let window = cx.open_window(options, move |window, cx| {
        let view = cx.new(|cx| Still::new(part, window, cx));
        let view = shown.get_or_init(|| view).clone();
        cx.new(|cx| Root::new(view, window, cx))
    });
    let window = window.await.map_err(|error| error.to_string())?;
    // What's in the first picture decides where everything is in the next one.
    let _ = easel.paint(window.into());
    cx.background_executor()
        .timer(Duration::from_millis(5))
        .await;
    let picture = easel.paint(window.into()).ok_or("nothing was painted")?;
    let height = still.get().map_or(px(HIGHEST), |still| {
        still.read_with(cx, |still, cx| still.height(cx))
    });
    let picture = picture.top((f32::from(height) * SCALE).ceil() as u32);
    let _ = window.update(cx, |_, window, _| window.remove_window());
    let mut png = picture.png();
    if png.as_ref().is_ok_and(|png| png.len() > LARGEST) {
        png = picture.half().png();
    }
    png.map_err(|error| error.to_string())
}
