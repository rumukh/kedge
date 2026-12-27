//! Questions that an extension has for the user.

use std::rc::Rc;

use gpui_kit::{App, SharedString, Window, component::WindowExt as _};
use kedge_link::extensions::quoted;
use kedge_transcript::safe;

/// Asks something in the name of an extension, and goes on after a yes. Nobody may take that for a
/// question from Kedge.
pub fn ask(
    extension: &str,
    question: &str,
    then: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let title: SharedString = format!("The extension {extension} asks").into();
    let question: SharedString = quoted(&safe::text(question)).into();
    let then = Rc::new(then);
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let then = then.clone();
        dialog
            .title(title.clone())
            .description(question.clone())
            .show_cancel(true)
            .ok_text("Yes, do it")
            .cancel_text("No")
            .on_ok(move |_, window, cx| {
                then(window, cx);
                true
            })
    });
}
