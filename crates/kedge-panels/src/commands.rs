//! Commands of extensions: from the list of all commands, from a prompt, or with a key.

use std::time::Duration;

use ahp_types::common::Uri;
use futures_util::future::{Either, select};
use gpui_kit::{
    App, AsyncWindowContext, ParentElement as _, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window,
    component::{
        WindowExt as _,
        notification::{Notification, NotificationType},
    },
    div,
    prelude::*,
};
use kedge_link::{
    client::Failure,
    extensions::{CommandDone, Confirmation, RUN_COMMAND, RunCommand, confirmation},
};
use kedge_transcript::safe;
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

/// All notes about commands are the same one, so there's only the last.
struct Note;

/// Runs a command, asks what it wants to be asked, and shows what it returns.
pub fn run(door: &Door, order: Order, window: &mut Window, cx: &mut App) {
    start(door.clone(), order, None, window, cx);
}

fn start(
    door: Door,
    order: Order,
    confirmed: Option<Confirmation>,
    window: &mut Window,
    cx: &mut App,
) {
    let request = RunCommand {
        id: Uuid::new_v4(),
        channel: order.session.clone(),
        extension: order.extension.clone(),
        command: order.command.clone(),
        text: order.text.clone(),
        confirmed,
    };
    let answer = door.ask::<CommandDone>(RUN_COMMAND, &request);
    // What the last one had to say is old now.
    window.remove_notification::<Note>(cx);
    window
        .spawn(cx, async move |cx: &mut AsyncWindowContext| {
            let pause = cx.background_executor().timer(PATIENCE);
            let (answer, was_slow) = match select(answer, pause).await {
                Either::Left((answer, _)) => (answer, false),
                Either::Right(((), answer)) => {
                    let note = note(&order, "Working on it …".into(), NotificationType::Info);
                    let _ = cx.update(|window, cx| {
                        window.push_notification(note.autohide(false), cx);
                    });
                    (answer.await, true)
                }
            };
            let _ = cx.update(|window, cx| {
                if was_slow {
                    window.remove_notification::<Note>(cx);
                }
                answered(door, order, answer, window, cx);
            });
        })
        .detach();
}

fn answered(
    door: Door,
    order: Order,
    answer: Result<CommandDone, Failure>,
    window: &mut Window,
    cx: &mut App,
) {
    let problem = match answer {
        Ok(CommandDone { text }) => {
            if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
                show(&order, &text, window, cx);
            }
            return;
        }
        Err(problem) => problem,
    };
    match confirmation(&problem) {
        Some(confirmation) => {
            let question = confirmation.question.clone();
            let extension = order.extension.clone();
            let again = move |window: &mut Window, cx: &mut App| {
                let confirmed = Some(confirmation.clone());
                start(door.clone(), order.clone(), confirmed, window, cx);
            };
            ask(&extension, &question, again, window, cx);
        }
        None => {
            let note = note(&order, problem.to_string(), NotificationType::Error);
            window.push_notification(note.autohide(false), cx);
        }
    }
}

fn note(order: &Order, text: String, kind: NotificationType) -> Notification {
    let title = format!("{}: {}", order.extension, safe::line(&order.title));
    Notification::new()
        .id::<Note>()
        .title(title)
        .message(safe::text(&text).into_owned())
        .with_type(kind)
}

fn show(order: &Order, text: &str, window: &mut Window, cx: &mut App) {
    let is_short = text.chars().count() <= LONGEST_NOTE && text.lines().count() <= 4;
    if is_short {
        let note = note(order, text.to_owned(), NotificationType::Info);
        window.push_notification(note, cx);
        return;
    }
    let title: SharedString = format!("{}: {}", order.extension, safe::line(&order.title)).into();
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
