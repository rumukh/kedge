//! What goes on in the background, above the prompt. The user can look at what a command prints, and
//! stop it.

use std::time::{Duration, Instant};

use gpui_kit::{
    App, AppContext as _, Context, Div, InteractiveElement as _, IntoElement, ParentElement as _,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Task, TextRun,
    Window,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
    },
    div, font,
    prelude::FluentBuilder as _,
    px,
};
use jiff::Zoned;
use sepulkit_link::client::Failure;
use sepulkit_transcript::{link::Target, safe, want::Want};
use tokio::sync::oneshot;

use super::Pane;
use crate::{
    background::{self, Command, Head, Strip},
    folder,
    view::{icon::Icon, look::Look as _},
    words,
};

/// How often to look for something new while the user looks at an output.
const READ_AGAIN: Duration = Duration::from_secs(1);

/// After this, the user can try once more to stop something.
const LONGEST_STOP: Duration = Duration::from_secs(20);

/// So much of a command is enough to tell it from others.
const ENOUGH_OF_A_COMMAND: f32 = 20.0;

#[derive(Default)]
pub struct Background {
    /// The user wants to see each of them.
    is_open: bool,
    output: Option<Output>,
    /// What the user has stopped, and when.
    stopping: Vec<(String, Instant)>,
    /// They have ended, and the user has read that.
    hidden: Vec<String>,
}

impl Background {
    fn is_stopping(&self, id: &str) -> bool {
        let mut stopping = self.stopping.iter();
        stopping.any(|(it, since)| it == id && since.elapsed() < LONGEST_STOP)
    }
}

/// What one of them has printed lately.
struct Output {
    id: String,
    /// `None` until it's here for the first time.
    text: Option<Result<SharedString, SharedString>>,
    scroll: ScrollHandle,
    /// It has ended, so nothing more comes.
    is_complete: bool,
    /// Ends when it's time to read it again.
    reading: Option<Task<()>>,
}

/// What the user does with them.
impl Pane {
    /// What the user sees of the output that they've opened.
    pub fn output(&self) -> Option<&str> {
        let output = self.background.output.as_ref()?;
        output.text.as_ref()?.as_deref().ok()
    }

    /// What's above the prompt. `None` if nothing goes on.
    pub fn strip(&self, cx: &App) -> Option<Strip> {
        // What sub-agents have done is only there to be read.
        let all = match self.start.is_none() && self.chat == self.key.chat() {
            true => self.extra(cx).background,
            false => return None,
        };
        let was_stopped = self.state(cx).is_some_and(background::was_stopped);
        background::strip(&all, &self.background.hidden, was_stopped)
    }

    /// Stops one of them, or all.
    pub fn stop_background(&mut self, only: Option<&str>, cx: &mut Context<Self>) {
        let commands = self.strip(cx).map(|strip| strip.commands);
        let running = commands.into_iter().flatten().filter(|it| it.is_running);
        let wanted = running.filter(|it| only.is_none_or(|only| only == it.id));
        let ids: Vec<String> = wanted.map(|it| it.id).collect();
        if ids.is_empty() {
            return;
        }
        let stopping = &mut self.background.stopping;
        stopping.retain(|(_, since)| since.elapsed() < LONGEST_STOP);
        stopping.extend(ids.iter().map(|id| (id.clone(), Instant::now())));
        let (link, chat) = (self.host(cx).link.clone(), self.chat.clone());
        let only = only.map(str::to_owned);
        let (failed, has_failed) = oneshot::channel();
        let stop = async move {
            let done = link.stop_background(&chat, only).await;
            let _ = failed.send(done.is_err());
            done
        };
        self.try_to(stop, cx);
        cx.spawn(async move |this, cx| {
            // If nobody has even tried it, it has failed, too.
            let has_failed = has_failed.await.unwrap_or(true);
            if !has_failed {
                cx.background_executor().timer(LONGEST_STOP).await;
            }
            let _ = this.update(cx, |this, cx| {
                if has_failed {
                    let stopping = &mut this.background.stopping;
                    stopping.retain(|(id, _)| !ids.contains(id));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn fold_background(&mut self, cx: &mut Context<Self>) {
        self.background.is_open = !self.background.is_open;
        if !self.background.is_open {
            self.background.output = None;
        }
        cx.notify();
    }

    /// Shows what this one prints, or hides it again.
    fn toggle_output(&mut self, id: &str, cx: &mut Context<Self>) {
        let before = self.background.output.take();
        if before.is_none_or(|output| output.id != id) {
            self.background.output = Some(Output {
                id: id.to_owned(),
                text: None,
                scroll: ScrollHandle::new(),
                is_complete: false,
                reading: None,
            });
        }
        cx.notify();
    }

    /// Looks for something new in the output that the user looks at. This only happens when all of it is
    /// drawn, so it stops when the user is somewhere else.
    fn read_output(&mut self, commands: &[Command], cx: &mut Context<Self>) {
        let (link, chat) = (self.host(cx).link.clone(), self.chat.clone());
        let output = &mut self.background.output;
        let is_it = |it: &&Command| output.as_ref().is_some_and(|output| output.id == it.id);
        let Some(command) = commands.iter().find(is_it) else {
            *output = None;
            return;
        };
        let has_ended = !command.is_running;
        let Some(output) = output else { return };
        if output.reading.is_some() || output.is_complete {
            return;
        }
        let id = output.id.clone();
        let read = cx.background_spawn(async move { link.read_background(&chat, &id).await });
        output.reading = Some(cx.spawn(async move |this, cx| {
            let text = read.await;
            let _ = this.update(cx, |this, cx| this.take_output(text, has_ended, cx));
            cx.background_executor().timer(READ_AGAIN).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(output) = &mut this.background.output {
                    output.reading = None;
                    cx.notify();
                }
            });
        }));
    }

    fn take_output(
        &mut self,
        text: Result<String, Failure>,
        has_ended: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(output) = &mut self.background.output else {
            return;
        };
        output.is_complete = has_ended;
        let text = match text {
            Ok(text) => Ok(safe::output(text.trim_end()).into_owned().into()),
            Err(problem) => Err(problem.to_string().into()),
        };
        // Whoever reads something further up stays there.
        let (at, end) = (output.scroll.offset().y, output.scroll.max_offset().y);
        if output.text.is_none() || at.abs() + cx.space(1.0) >= end.abs() {
            output.scroll.scroll_to_bottom();
        }
        output.text = Some(text);
        cx.notify();
    }

    fn hide_end(&mut self, id: &str, cx: &mut Context<Self>) {
        self.background.hidden.push(id.to_owned());
        cx.notify();
    }

    /// The file with everything that this one has printed.
    fn open_output(&mut self, id: &str, cx: &mut Context<Self>) {
        let all = self.extra(cx).background;
        let file = all
            .into_iter()
            .find(|it| it.id == id)
            .and_then(|it| it.file);
        let file = file.and_then(|file| folder::path_of(&file));
        if let Some(target) = file.and_then(|file| Target::file(&file, None)) {
            self.carry_out(Want::Open(target), cx);
        }
    }
}

/// How they look.
impl Pane {
    pub(super) fn in_background(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let Some(Strip { head, commands }) = self.strip(cx) else {
            self.background.output = None;
            return None;
        };
        self.read_output(&commands, cx);
        let is_open = self.background.is_open || head.as_ref().is_none_or(|head| !head.can_fold);
        let head = head.map(|head| self.head_of_background(&head, &commands, is_open, cx));
        // An end is news.
        let is_shown = |it: &&Command| is_open || !it.is_running;
        let rows = commands.iter().filter(is_shown).enumerate();
        let rows: Vec<Div> = rows
            .map(|(index, command)| self.in_background_line(index, command, window, cx))
            .collect();
        let theme = cx.theme();
        Some(
            div()
                .id("background")
                .w_full()
                .mb(cx.space(0.5))
                .py(cx.space(0.25))
                // There can be many, and the conversation needs some room, too.
                .max_h(cx.space(18.0))
                .overflow_y_scroll()
                .rounded(theme.radius_lg)
                .bg(theme.muted)
                .text_size(cx.small())
                .children(head)
                .children(rows),
        )
    }

    fn line_of_background(&self, cx: &App) -> Div {
        div()
            .min_h(cx.space(2.0))
            .px(cx.space(0.8))
            .flex()
            .items_center()
            .gap(cx.space(0.6))
    }

    fn head_of_background(
        &self,
        head: &Head,
        commands: &[Command],
        is_open: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.theme();
        let icon = match head.can_fold {
            true => Icon::Start.show(cx.space(1.0), cx.quiet()),
            false => Icon::Warning.show(cx.space(1.1), theme.warning),
        };
        let names = (!is_open).then(|| {
            let names: Vec<&str> = commands.iter().map(|it| it.line.as_str()).collect();
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(cx.quiet())
                .child(names.join(", "))
        });
        let stop = (head.can_stop_all && is_open && self.host(cx).can_change()).then(|| {
            Button::new("stop-background")
                .small()
                .outline()
                .label("Stop all")
                .on_click(cx.listener(|this, _, _, cx| this.stop_background(None, cx)))
        });
        let fold = head.can_fold.then(|| {
            Button::new("fold-background")
                .small()
                .ghost()
                .icon(if is_open { Icon::Down } else { Icon::Right }.in_button())
                .tooltip(if is_open {
                    "Show less"
                } else {
                    "Show all of them"
                })
                .on_click(cx.listener(|this, _, _, cx| this.fold_background(cx)))
        });
        self.line_of_background(cx)
            .child(icon.into_any_element())
            .child(div().min_w_0().child(head.text.clone()))
            .child(names.unwrap_or_else(|| div().flex_1()))
            .children(stop)
            .children(fold)
    }

    fn in_background_line(
        &self,
        index: usize,
        command: &Command,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.theme();
        let is_stopping = command.is_running && self.background.is_stopping(&command.id);
        let since = command.since.filter(|_| command.is_running);
        let since = since.map(|since| format!("since {}", words::since(since, &Zoned::now())));
        let about = match is_stopping {
            true => "stopping…".to_owned(),
            false => {
                let about = Some(command.about.clone()).filter(|about| !about.is_empty());
                about
                    .into_iter()
                    .chain(since)
                    .collect::<Vec<_>>()
                    .join(" · ")
            }
        };
        let icon = match command.is_running {
            true => Icon::Start.show(cx.space(1.0), cx.quiet()),
            false => Icon::Warning.show(cx.space(1.1), theme.warning),
        };
        let output = self.background.output.as_ref();
        let output = output.filter(|output| output.id == command.id);
        let (id, is_open) = (command.id.clone(), output.is_some());
        let toggle = Button::new(("output", index))
            .small()
            .ghost()
            .icon(if is_open { Icon::Down } else { Icon::Right }.in_button())
            .tooltip(match is_open {
                true => "Hide its output",
                false => "Show its output",
            })
            .on_click(cx.listener({
                let id = id.clone();
                move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_output(&id, cx);
                }
            }));
        let button = match command.is_running {
            true if !self.host(cx).can_change() => None,
            true => Some(
                Button::new(("stop-this", index))
                    .small()
                    .outline()
                    .label("Stop")
                    .disabled(is_stopping)
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.stop_background(Some(&id), cx);
                        }
                    })),
            ),
            false => Some(
                Button::new(("hide-end", index))
                    .small()
                    .ghost()
                    .icon(Icon::Close.in_button())
                    .tooltip("Hide this")
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hide_end(&id, cx);
                        }
                    })),
            ),
        };
        let line = self
            .line_of_background(cx)
            .id(("in-background", index))
            .cursor_pointer()
            .on_click(cx.listener({
                let id = id.clone();
                move |this, _, _, cx| this.toggle_output(&id, cx)
            }))
            .child(icon)
            .child(texts(command, about, window, cx))
            .child(toggle)
            .children(button);
        let output = output.map(|output| self.output_in_background(output, id, cx));
        div().w_full().child(line).children(output)
    }

    fn output_in_background(&self, output: &Output, id: String, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (text, is_output): (SharedString, _) = match &output.text {
            None => ("Loading…".into(), false),
            Some(Err(problem)) => (problem.clone(), false),
            Some(Ok(text)) if text.is_empty() => ("It hasn't printed anything.".into(), false),
            Some(Ok(text)) => (text.clone(), true),
        };
        let text = div()
            .id("output-in-background")
            .w_full()
            .max_h(cx.space(12.0))
            .overflow_y_scroll()
            .track_scroll(&output.scroll)
            .px(cx.space(0.7))
            .py(cx.space(0.5))
            .rounded(theme.radius)
            .bg(theme.background)
            .map(|text| match is_output {
                true => text
                    .font_family(theme.mono_font_family.clone())
                    .text_size(theme.mono_font_size),
                false => text.text_color(cx.quiet()),
            })
            .child(text);
        let all = is_output.then(|| {
            Button::new("open-output")
                .small()
                .ghost()
                .label("Open everything it has printed")
                .on_click(cx.listener(move |this, _, _, cx| this.open_output(&id, cx)))
        });
        div()
            .px(cx.space(0.8))
            .pb(cx.space(0.4))
            .flex()
            .flex_col()
            .items_start()
            .gap(cx.space(0.3))
            .when(is_output, |it| it.pt(cx.space(0.1)))
            .child(text)
            .children(all)
    }
}

/// A command, and what else there's to say. If there's no room for both, that goes into a second line,
/// and if it's no news, nobody sees that.
fn texts(command: &Command, about: String, window: &Window, cx: &App) -> Div {
    let theme = cx.theme();
    let line = SharedString::from(command.line.clone());
    let run = TextRun {
        len: line.len(),
        font: font(theme.mono_font_family.clone()),
        color: theme.foreground,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let system = window.text_system();
    let shaped = system.shape_line(line.clone(), theme.mono_font_size, &[run], None);
    // Rounding can make a difference of less than a pixel.
    let width = shaped.width.ceil() + px(1.0);
    let line = div()
        .flex_basis(width.min(cx.space(ENOUGH_OF_A_COMMAND)))
        .flex_grow_1()
        .flex_shrink_1()
        .min_w_0()
        .max_w(width)
        .truncate()
        .font_family(theme.mono_font_family.clone())
        .text_size(theme.mono_font_size)
        .child(line);
    let about = div()
        .max_w_full()
        .truncate()
        .text_size(cx.smaller())
        .text_color(cx.quiet())
        .child(about);
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(cx.space(0.6))
        .when(command.is_running, |texts| {
            texts.h(cx.space(1.6)).overflow_hidden()
        })
        .child(line)
        .child(about)
}
