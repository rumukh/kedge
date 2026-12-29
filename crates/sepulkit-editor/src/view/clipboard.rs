//! Copy, cut and paste.
//!
//! Programs may only make what was copied from them when somebody asks for it, and some take
//! seconds. So all of this happens on a thread of its own, and the user can go on typing.

use std::{cell::RefCell, path::PathBuf, rc::Rc, sync::Arc, time::Duration};

use bytes::Bytes;
use futures_channel::oneshot;
use gpui_kit::{App, Context, FutureExt as _, Global, Window};

use super::Editor;
use crate::{
    device::Device,
    document::Mark,
    field::Copied,
    fragment::{Chip, Fragment, Picture},
    html,
    images::Source,
};

/// What's on the clipboard. If there are several things, the most useful one.
#[derive(Default)]
pub enum Content {
    #[default]
    Nothing,
    Files(Vec<PathBuf>),
    Text(Text),
    Image(Source),
}

#[derive(Default)]
pub struct Text {
    pub plain: String,
    pub html: Option<String>,
    /// Says that it comes from an editor of this process, and which copy it was.
    pub ticket: Option<String>,
}

/// The clipboard of the system, or something else in tests. It wants to know who's asking.
pub trait System: 'static {
    /// The answer is `None` if the clipboard can't be read.
    fn read(&self, window: &Window, cx: &App) -> oneshot::Receiver<Option<Content>>;

    /// The answer says whether it worked.
    fn write(
        &self,
        text: String,
        ticket: String,
        window: &Window,
        cx: &App,
    ) -> oneshot::Receiver<bool>;

    /// The same for the content of an image file.
    fn write_image(&self, content: Bytes, window: &Window, cx: &App) -> oneshot::Receiver<bool>;

    /// There was no answer for so long that nobody waits for it any more.
    fn give_up(&self) {}
}

/// All editors share it. Without it, they can't copy and paste.
pub struct Clipboard {
    system: Rc<dyn System>,
    last: Option<Last>,
    count: u64,
}

/// What was copied last, with its chips.
struct Last {
    ticket: String,
    content: Fragment,
    /// The one that the prompt was for.
    device: Device,
}

impl Global for Clipboard {}

impl Clipboard {
    pub fn install(system: impl System, cx: &mut App) {
        cx.set_global(Self {
            system: Rc::new(system),
            last: None,
            count: 0,
        });
    }
}

/// Puts an image on the clipboard, for all programs. `content` is that of an image file. The answer says
/// whether it worked.
pub fn copy_image(content: Bytes, window: &Window, cx: &App) -> oneshot::Receiver<bool> {
    match cx.try_global::<Clipboard>() {
        Some(clipboard) => clipboard.system.write_image(content, window, cx),
        None => answered(false),
    }
}

/// Only within this process.
#[derive(Default)]
pub struct Private(RefCell<Option<Copy>>);

#[derive(Clone)]
enum Copy {
    Text { plain: String, ticket: String },
    Image(Bytes),
}

impl System for Private {
    fn read(&self, _: &Window, _: &App) -> oneshot::Receiver<Option<Content>> {
        answered(Some(match self.0.borrow().clone() {
            Some(Copy::Text { plain, ticket }) => Content::Text(Text {
                plain,
                html: None,
                ticket: Some(ticket),
            }),
            Some(Copy::Image(content)) => Content::Image(Source::File(content)),
            None => Content::Nothing,
        }))
    }

    fn write(&self, plain: String, ticket: String, _: &Window, _: &App) -> oneshot::Receiver<bool> {
        self.0.replace(Some(Copy::Text { plain, ticket }));
        answered(true)
    }

    fn write_image(&self, content: Bytes, _: &Window, _: &App) -> oneshot::Receiver<bool> {
        self.0.replace(Some(Copy::Image(content)));
        answered(true)
    }
}

pub fn answered<T>(answer: T) -> oneshot::Receiver<T> {
    let (sender, receiver) = oneshot::channel();
    let _ = sender.send(answer);
    receiver
}

/// After this time, the user learns what they're waiting for.
pub const PATIENCE: Duration = Duration::from_millis(400);
/// After this time, nothing will come any more.
const LONGEST: Duration = Duration::from_secs(10);

pub const IN_USE: &str = "Another program is using the clipboard. Please try again.";

impl Editor {
    pub(super) fn copy(&mut self, window: &Window, cx: &mut Context<Self>) {
        let document = self.field.document();
        if !document.has_selection() || !cx.has_global::<Clipboard>() {
            return;
        }
        self.end_composition(cx);
        let document = self.field.document();
        let selected = document.fragment(document.selected());
        let text = selected.to_plain_text();
        let clipboard = cx.global_mut::<Clipboard>();
        clipboard.count += 1;
        let ticket = format!("{} {}", std::process::id(), clipboard.count);
        clipboard.last = Some(Last {
            ticket: ticket.clone(),
            content: selected,
            device: self.device,
        });
        let system = clipboard.system.clone();
        let done = system.write(text, ticket, window, cx);
        cx.spawn(async move |this, cx| {
            if !done.await.unwrap_or(false) {
                let _ = this.update(cx, |this, cx| {
                    this.field.notify(IN_USE);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn cut(&mut self, window: &Window, cx: &mut Context<Self>) {
        if cx.has_global::<Clipboard>() {
            self.copy(window, cx);
            self.field.delete_selection();
            self.follow_up(cx);
        }
    }

    pub(super) fn paste(&mut self, is_plain: bool, window: &Window, cx: &mut Context<Self>) {
        if !cx.has_global::<Clipboard>() {
            return;
        }
        self.end_composition(cx);
        let mark = self.field.start_paste();
        self.follow_up(cx);
        let system = cx.global::<Clipboard>().system.clone();
        let content = system.read(window, cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update(cx, |this, cx| {
                if this.field.is_pasting(mark) {
                    this.field.notify(WAITING);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            let content = content.with_timeout(LONGEST, &executor).await;
            if content.is_err() {
                system.give_up();
            }
            let content = content.ok().and_then(Result::ok).flatten();
            // Turning formatted text into Markdown can take a while as well.
            let content = executor.spawn(async move { content.map(convert) }).await;
            let _ = this.update(cx, |this, cx| {
                this.pasted(mark, content, is_plain, cx);
                this.follow_up(cx);
            });
        })
        .detach();
    }

    fn pasted(
        &mut self,
        mark: Mark,
        content: Option<(Content, Option<String>)>,
        is_plain: bool,
        cx: &mut Context<Self>,
    ) {
        if self.field.notice() == Some(WAITING) {
            self.field.clear_notice();
        }
        let copied = match content {
            Some((Content::Text(text), markdown)) => {
                let last = cx.global::<Clipboard>().last.as_ref();
                let last = last.filter(|last| text.ticket.as_ref() == Some(&last.ticket));
                let original = last.map(|last| {
                    let bring = |chip: &Chip| last.device.bring(chip, self.device);
                    last.content.with_chips(bring)
                });
                Some(Copied {
                    original,
                    plain: text.plain,
                    markdown,
                })
            }
            Some((Content::Files(paths), _)) if is_plain => {
                let paths = paths.iter().map(|path| path.to_string_lossy());
                Some(Copied {
                    plain: paths.collect::<Vec<_>>().join("\n"),
                    ..Copied::default()
                })
            }
            Some((Content::Files(paths), _)) => {
                let chips = paths
                    .iter()
                    .map(|path| self.chip_for(super::file(path), cx));
                let chips = chips.collect();
                self.field.paste_chips(mark, chips);
                return;
            }
            Some((Content::Image(source), _)) => {
                let picture = Arc::new(Picture::loading(None));
                self.load(picture.clone(), move || Some(source), cx);
                self.field.paste_chips(mark, vec![Chip::Image(picture)]);
                return;
            }
            Some((Content::Nothing, _)) => None,
            None => {
                self.field.notify(IN_USE);
                None
            }
        };
        self.field.paste(mark, copied, is_plain);
    }
}

const WAITING: &str = "Waiting for the program that this was copied from…";

/// Adds the Markdown to formatted text.
fn convert(content: Content) -> (Content, Option<String>) {
    match content {
        Content::Text(mut text) => {
            let html = text.html.take();
            let markdown = html.as_deref().and_then(html::to_markdown);
            // Some programs only give formatted text. But maybe it's just an indentation.
            if text.plain.trim().is_empty() {
                let read = html.as_deref().map(html::to_plain_text);
                let read = read.filter(|read| !read.trim().is_empty());
                text.plain = read.unwrap_or(text.plain);
            }
            (Content::Text(text), markdown)
        }
        content => (content, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spaces_stay_as_they_are_and_formatted_text_is_enough() {
        let read = |plain: &str, html: &str| {
            let text = Text {
                plain: plain.into(),
                html: Some(html.into()),
                ticket: None,
            };
            match convert(Content::Text(text)) {
                (Content::Text(text), markdown) => (text.plain, markdown),
                _ => panic!("it was a text"),
            }
        };
        let plain = |text: &str| (text.to_owned(), None);
        assert_eq!(read("    ", "<span>    </span>"), plain("    "));
        assert_eq!(read("\n\n", "<p>&nbsp;</p><br><br>"), plain("\n\n"));
        assert_eq!(read("", "<p>a</p>"), plain("a"));
        let bold = ("a b".to_owned(), Some("a **b**".to_owned()));
        assert_eq!(read(" ", "a <b>b</b>"), bold);
    }
}
