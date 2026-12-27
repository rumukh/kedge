//! The same as `windows` for Linux and macOS, as far as GPUI has it. The app is only a preview there.
//!
//! What's missing: formatted text from the clipboard, reading it without holding up the window if
//! another program is slow, and an end for the preview of an input method.

use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use futures_channel::oneshot;
use gpui_kit::{App, ClipboardEntry, ClipboardItem, Window};

use super::clipboard::{Content, System, Text, answered};
use crate::images::Source;

/// The clipboard that all programs share.
pub struct Shared;

impl System for Shared {
    fn read(&self, _: &Window, cx: &App) -> oneshot::Receiver<Option<Content>> {
        let item = cx.read_from_clipboard();
        answered(Some(item.map(content).unwrap_or_default()))
    }

    fn write(&self, text: String, ticket: String, _: &Window, cx: &App) -> oneshot::Receiver<bool> {
        cx.write_to_clipboard(ClipboardItem::new_string_with_metadata(text, ticket));
        answered(true)
    }
}

fn content(item: ClipboardItem) -> Content {
    let (mut text, mut blank, mut image) = (None, None, None);
    for entry in item.into_entries() {
        match entry {
            ClipboardEntry::ExternalPaths(paths) => return Content::Files(paths.paths().to_vec()),
            ClipboardEntry::Image(found) => image = Some(Source::File(found.bytes.into())),
            ClipboardEntry::String(found) => {
                let is_blank = found.text.trim().is_empty();
                let found = Text {
                    plain: found.text,
                    html: None,
                    ticket: found.metadata,
                };
                *if is_blank { &mut blank } else { &mut text } = Some(found);
            }
        }
    }
    let text = text.map(Content::Text).or(image.map(Content::Image));
    // Only an indentation or an empty line.
    text.or(blank.map(Content::Text)).unwrap_or_default()
}

/// If a key is held down, it repeats after this time at the latest. On a Mac, people can choose up to
/// 1.8 seconds.
pub const FIRST_REPETITION: Duration = Duration::from_secs(2);

thread_local! {
    /// Enter or Escape, if that was the last key, and when it was pressed.
    static LAST_KEY: Cell<Option<(&'static str, Instant)>> = const { Cell::new(None) };
}

/// Nobody can say here which keys are held, so this remembers what was pressed anywhere in the app.
pub fn listen(cx: &mut App) {
    cx.intercept_keystrokes(|event, _, _| {
        let key = match event.keystroke.key.as_str() {
            "enter" => Some("enter"),
            "escape" => Some("escape"),
            _ => None,
        };
        LAST_KEY.set(key.map(|key| (key, Instant::now())));
    })
    .detach();
}

/// Enter or Escape, if the user may still hold it. If not, the editor may ignore it once.
pub fn held_key() -> Option<&'static str> {
    let (key, at) = LAST_KEY.get()?;
    (at.elapsed() < FIRST_REPETITION).then_some(key)
}

pub fn cancel_composition() {}

#[cfg(test)]
mod tests {
    use gpui_kit::{ClipboardString, ExternalPaths, Image, ImageFormat};

    use super::*;

    #[test]
    fn the_most_useful_content_counts() {
        let text = |text: &str| ClipboardEntry::String(ClipboardString::new(text.into()));
        let image = || ClipboardEntry::Image(Image::from_bytes(ImageFormat::Png, vec![1]));
        let files = || {
            let paths = ["/a/b.txt".into()];
            ClipboardEntry::ExternalPaths(ExternalPaths(paths.into_iter().collect()))
        };
        for (entries, expected) in [
            (vec![], "nothing"),
            (vec![text("a"), image()], "text a"),
            (vec![image(), text("a")], "text a"),
            (vec![image(), text(" ")], "image"),
            (vec![text(" "), image()], "image"),
            (vec![text(" ")], "text  "),
            (vec![text("/a/b.txt"), files()], "files"),
        ] {
            let found = match content(ClipboardItem { entries }) {
                Content::Nothing => "nothing".to_owned(),
                Content::Files(_) => "files".to_owned(),
                Content::Text(text) => format!("text {}", text.plain),
                Content::Image(_) => "image".to_owned(),
            };
            assert_eq!(found, expected);
        }
    }
}
