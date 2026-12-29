//! Questions that an extension has for the user.

use std::{cell::Cell, rc::Rc};

use gpui_kit::{App, SharedString, Window, component::WindowExt as _};
use sepulkit_link::extensions::quoted;
use sepulkit_transcript::safe;

/// Asks something in the name of an extension. Nobody may take that for a question from Sepulkit.
/// `answered` hears whether it's a yes. Whoever closes the question says no.
pub fn ask(
    extension: &str,
    question: &str,
    answered: impl FnOnce(bool, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let title: SharedString = format!("The extension {extension} asks").into();
    let question: SharedString = quoted(&safe::text(question)).into();
    // After a yes, the dialog closes, too.
    let answered = Rc::new(Cell::new(Some(answered)));
    let answer = move |is_yes: bool, window: &mut Window, cx: &mut App| {
        if let Some(answered) = answered.take() {
            answered(is_yes, window, cx);
        }
    };
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (yes, no) = (answer.clone(), answer.clone());
        dialog
            .title(title.clone())
            .description(question.clone())
            .show_cancel(true)
            .ok_text("Yes, do it")
            .cancel_text("No")
            .on_ok(move |_, window, cx| {
                yes(true, window, cx);
                true
            })
            .on_close(move |_, window, cx| no(false, window, cx))
    });
}
