//! Commands of extensions: from the list of all commands, from a prompt, or with a key.

use std::{mem::take, time::Duration};

use ahp_types::common::Uri;
use futures_util::future::{Either, select};
use gpui_kit::{
    App, AsyncWindowContext, Global, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window,
    component::WindowExt as _,
    component::notification::{Notification, NotificationType},
    div,
    prelude::*,
};
use sepulkit_link::{
    client::Failure,
    extensions::{CommandDone, Confirmation, RUN_COMMAND, RunCommand, confirmation},
};
use sepulkit_transcript::{safe, view::icon::Icon};
use uuid::Uuid;

use crate::{ask::ask, door::Door, look::Look as _};

/// The window says that it's still working on a command after this time.
const PATIENCE: Duration = Duration::from_millis(400);

/// Longer answers get a window of their own, so that they don't go away while somebody reads.
const LONGEST_NOTE: usize = 240;

/// What's to be done, and for which session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Order {
    pub session: Uri,
    pub extension: String,
    pub command: String,
    pub title: String,
    /// What the user has written after the name.
    pub text: String,
}

/// How a command has ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// Or it has asked something, and the user has said no.
    Done,
    /// The window says why. The user may want to try it again.
    Failed,
}

/// Whoever keeps what the user has written for a command wants to know when it's over.
pub type WhenOver = Box<dyn FnOnce(End, &mut App)>;

/// Several commands can run at once, and each has at most one note.
struct Note;

#[derive(Default)]
struct Runs {
    newest: usize,
    /// Their notes only stay until the user starts another one.
    over: Vec<usize>,
}

impl Global for Runs {}

/// One command from its start to its end. It may ask something in between.
struct Run {
    number: usize,
    door: Door,
    order: Order,
    when_over: Option<WhenOver>,
}

/// Runs a command, asks what it wants to be asked, and shows what it returns. Without a connection, it fails at once.
pub fn run(
    door: &Door,
    order: Order,
    when_over: Option<WhenOver>,
    window: &mut Window,
    cx: &mut App,
) {
    let runs = cx.default_global::<Runs>();
    runs.newest += 1;
    let number = runs.newest;
    for old in take(&mut runs.over) {
        window.remove_notification1::<Note>(old, cx);
    }
    let run = Run {
        number,
        door: door.clone(),
        order,
        when_over,
    };
    run.start(None, window, cx);
}

impl Run {
    fn start(self, confirmed: Option<Confirmation>, window: &mut Window, cx: &mut App) {
        let request = RunCommand {
            id: Uuid::new_v4(),
            channel: self.order.session.clone(),
            extension: self.order.extension.clone(),
            command: self.order.command.clone(),
            text: self.order.text.clone(),
            confirmed,
        };
        let answer = self.door.ask_now::<CommandDone>(RUN_COMMAND, &request);
        window
            .spawn(cx, async move |cx: &mut AsyncWindowContext| {
                let pause = cx.background_executor().timer(PATIENCE);
                let (answer, was_slow) = match select(answer, pause).await {
                    Either::Left((answer, _)) => (answer, false),
                    Either::Right(((), answer)) => {
                        let note = self.note("Working on it …", NotificationType::Info);
                        let _ = cx.update(|window, cx| {
                            window.push_notification(note.autohide(false), cx);
                        });
                        (answer.await, true)
                    }
                };
                let _ = cx.update(|window, cx| {
                    if was_slow {
                        window.remove_notification1::<Note>(self.number, cx);
                    }
                    self.answered(answer, window, cx);
                });
            })
            .detach();
    }

    fn answered(self, answer: Result<CommandDone, Failure>, window: &mut Window, cx: &mut App) {
        let problem = match answer {
            Ok(CommandDone { text }) => {
                if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
                    self.show(&text, window, cx);
                }
                return self.end(End::Done, cx);
            }
            Err(problem) => problem,
        };
        if let Some(confirmation) = confirmation(&problem) {
            let question = confirmation.question.clone();
            let extension = self.order.extension.clone();
            let answered = move |is_yes: bool, window: &mut Window, cx: &mut App| match is_yes {
                true => self.start(Some(confirmation), window, cx),
                false => self.end(End::Done, cx),
            };
            return ask(&extension, &question, answered, window, cx);
        }
        let note = self.note(&problem.to_string(), NotificationType::Error);
        window.push_notification(note.autohide(false), cx);
        self.end(End::Failed, cx);
    }

    fn end(self, end: End, cx: &mut App) {
        cx.default_global::<Runs>().over.push(self.number);
        if let Some(when_over) = self.when_over {
            when_over(end, cx);
        }
    }

    fn title(&self) -> SharedString {
        let title = safe::line(&self.order.title);
        format!("{}: {title}", self.order.extension).into()
    }

    fn note(&self, text: &str, kind: NotificationType) -> Notification {
        let note = Notification::new()
            .id1::<Note>(self.number)
            .title(self.title())
            .message(safe::text(text).into_owned());
        // With a type, it has the icon of that.
        match kind {
            NotificationType::Error => note.with_type(kind),
            _ => note.icon(Icon::Extension.in_button()),
        }
    }

    fn show(&self, text: &str, window: &mut Window, cx: &mut App) {
        let is_short = text.chars().count() <= LONGEST_NOTE && text.lines().count() <= 4;
        if is_short {
            let note = self.note(text, NotificationType::Info);
            window.push_notification(note, cx);
            return;
        }
        let title = self.title();
        let text: SharedString = safe::text(text).into_owned().into();
        window.open_dialog(cx, move |dialog, window, cx| {
            let most = window.viewport_size().height * 0.7;
            dialog.title(title.clone()).width(cx.space(48.0)).child(
                div()
                    .id("answer")
                    .max_h(most)
                    .overflow_y_scroll()
                    .child(text.clone()),
            )
        });
    }
}
