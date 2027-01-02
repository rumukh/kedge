//! The box with the editor, its buttons, and the line below.

use std::path::PathBuf;

use gpui_kit::{
    App, Context, Div, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _,
    PathPromptOptions, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
    },
    div, px, relative,
};
use sepulkit_editor::File;
use sepulkit_link::extension::{Cost, Together, UseOfKeeping};

use super::{Hint, Pane, When};
use crate::{
    host,
    sessions::Entry,
    view::{
        commands::{self, tip},
        files::choose,
        icon::Icon,
        look::{FIRST, Look as _, explain},
    },
    words,
};

/// So that there's room for the rest of the line. A tooltip has all of it.
const LONGEST_PATH: usize = 48;

/// For whoever wants a new one.
pub(super) const NEW_AUTOMATION: &str =
    "Say what should happen, and when. The agent sets it up and asks you once.";

impl Pane {
    /// What Enter does now, or what the user has come here for. An empty editor says it.
    pub(super) fn tell_what_enter_does(&mut self, cx: &mut Context<Self>) {
        let start = self.start.as_ref();
        let on = self.host(cx).on();
        let wants_automation = self.hint == Some(Hint::Inside);
        let text = if start.is_some_and(|start| start.read(cx).is_asking(cx)) {
            let no = match self.host(cx).allows_all() {
                true => "Alt+N doesn't",
                false => "with Alt+N the agent asks every time",
            };
            format!("Alt+Y trusts the folder{on}, {no}")
        } else if wants_automation && !self.is_asking(cx) {
            NEW_AUTOMATION.into()
        } else if self.is_new_chat(cx) {
            format!("What do you want to know or have done{on}?")
        } else if start.is_some() {
            format!("What should the agent do{on}?")
        } else if self.turn(cx).is_none() {
            format!("What's next{on}?")
        } else if self.is_asking(cx) {
            let all = match self.host(cx).can_allow_all() {
                true => ", Alt+A allows all",
                false => "",
            };
            format!(
                "Alt+Y allows it{on}, Alt+N denies it{all}. Or write what the agent should do instead."
            )
        } else {
            match self.when_of_enter(cx) {
                // No model can take it at once while it's thinking or writing.
                When::Now => {
                    "Enter tells the agent before its next step, Alt+Enter after this turn"
                }
                When::Later => {
                    "An automation is at work. Enter tells the agent after this turn, Alt+Enter \
                     before its next step"
                }
            }
            .into()
        };
        if self.placeholder != text {
            self.placeholder.clone_from(&text);
            self.editor
                .update(cx, |editor, cx| editor.set_placeholder(text, cx));
        }
    }

    pub(super) fn composer(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        // Before the host is there, nobody knows which ones there are.
        let has_models = !self.host(cx).models.is_empty();
        // If there's little room, its name gets shorter, and then the buttons get a line of their own.
        let model = div()
            .relative()
            .flex_1()
            .min_w(cx.space(4.0))
            .flex()
            .children(self.model_menu(cx))
            .children(has_models.then(|| self.model_button(cx)));
        let send = div()
            .ml_auto()
            .max_w_full()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap(cx.space(0.35))
            .children(self.send_buttons(cx));
        let add = Button::new("add")
            .ghost()
            .small()
            .icon(Icon::Attach.in_button())
            .tooltip(tip("Add files and images", &commands::AddFiles))
            .on_click(cx.listener(|this, _, _, cx| this.browse_files(cx)));
        let theme = cx.theme();
        let is_focused = self.editor.focus_handle(cx).is_focused(window);
        div()
            .w_full()
            .flex()
            .flex_col()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(match is_focused {
                true => theme.ring,
                false => theme.input,
            })
            .bg(match theme.mode.is_dark() {
                true => theme.muted,
                false => theme.popover,
            })
            .child(self.editor.clone())
            .child(
                div()
                    .px(cx.space(0.5))
                    .pb(cx.space(0.5))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(cx.space(0.35))
                    .child(add)
                    .child(model)
                    .child(send),
            )
    }

    /// What there's instead of the prompt in a session that the user can only watch.
    pub(super) fn only_watched(&self, cx: &App) -> Option<Div> {
        let text = self.host(cx).only_watched()?;
        let theme = cx.theme();
        let line = div()
            .w_full()
            .px(cx.space(0.9))
            .py(cx.space(0.7))
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .text_color(cx.quiet())
            .child(text);
        Some(line)
    }

    fn model_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label: SharedString = match self.model(cx) {
            Some(choice) => host::describe(&choice, self.host(cx)).into(),
            None => "Choose a model".into(),
        };
        Button::new("model")
            .ghost()
            .small()
            .label(label)
            .dropdown_caret(true)
            .disabled(self.is_locked())
            .flex_shrink(1.0)
            .min_w_0()
            .tooltip(tip("Choose the model", &commands::ChooseModel))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_models(window, cx)))
    }

    /// While the agent works, they say where a prompt goes.
    fn send_buttons(&self, cx: &mut Context<Self>) -> Vec<Button> {
        let has_prompt = !self.editor.read(cx).is_empty();
        let usual = self.when_of_enter(cx);
        let send = |when: When| {
            // The one that does the same as Enter doesn't say more than that either.
            let said = Some(when).filter(|when| *when != usual);
            Button::new(match when {
                When::Now => "send",
                When::Later => "later",
            })
            .small()
            .disabled(!has_prompt)
            .on_click(cx.listener(move |this, _, _, cx| this.send_prompt(said, cx)))
        };
        // When the agent gets a waiting prompt is up to the buttons next to that one.
        let change = self.editor.read(cx).changing().map(|_| {
            Button::new("save-change")
                .small()
                .primary()
                .label("Save")
                .disabled(!has_prompt)
                .tooltip("Save what you've changed  Enter")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.editor.update(cx, |editor, cx| editor.send(cx));
                }))
        });
        let (now, later) = (send(When::Now), send(When::Later));
        if self.turn(cx).is_none() {
            let now = now.primary().icon(Icon::Send.in_button());
            return vec![change.unwrap_or_else(|| now.tooltip("Send  Enter"))];
        }
        let stop = Button::new("stop")
            .outline()
            .small()
            .icon(Icon::Stop.in_button())
            .label(match (&self.stopping, &self.interrupting) {
                (Some(_), _) => "Stopping…",
                (None, Some(_)) => "Escape again to stop",
                (None, None) => "Stop",
            })
            .disabled(self.stopping.is_some())
            .tooltip("Stop the agent  Escape, twice")
            .on_click(cx.listener(|this, _, _, cx| this.stop(cx)));
        if !has_prompt {
            return vec![stop];
        }
        if let Some(change) = change {
            return vec![stop, change];
        }
        let (now, later) = (
            now.label("Before the next step"),
            later.label("After this turn"),
        );
        let when_done = "The agent gets it when it's done";
        // The highlighted one does the same as Enter. Both always stay where they are, because the turn of an
        // automation may begin just before a click.
        let (later, now) = match usual {
            When::Later => {
                let stops = "This stops the automation, and the agent gets it before its next step";
                let later = later.primary().tooltip(format!("{when_done}  Enter"));
                (
                    later,
                    now.outline().tooltip(tip(stops, &commands::SendLater)),
                )
            }
            When::Now => {
                let when = match self.is_asking(cx) {
                    true => "Instead of your answer. The agent won't do what it asks for  Enter",
                    false => "The agent gets it before it starts anything else  Enter",
                };
                let later = later
                    .outline()
                    .tooltip(tip(when_done, &commands::SendLater));
                (later, now.primary().tooltip(when))
            }
        };
        vec![stop, later, now]
    }

    pub fn browse_files(&mut self, cx: &mut Context<Self>) {
        let options = PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add".into()),
        };
        let paths = choose(options, cx);
        cx.spawn(async move |this, cx| {
            let paths = paths.await;
            if !paths.is_empty() {
                let _ = this.update(cx, |this, cx| this.add_files(&paths, cx));
            }
        })
        .detach();
    }

    fn add_files(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let files = paths.iter().map(|path| File {
            path: path.to_string_lossy().into_owned(),
            label: words::file(path),
            is_here: false,
        });
        let files = files.collect();
        self.editor
            .update(cx, |editor, cx| editor.add_files(files, cx));
    }

    /// The user has dropped them somewhere in the session. A new one takes a folder as its place, but
    /// not if the agent should work on another device.
    pub(super) fn take_files(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(start) = &self.start
            && start.read(cx).place().is_none()
            && self.key.host.is_here()
        {
            if let Some(path) = paths.first() {
                start.update(cx, |start, cx| start.take(path.clone(), cx));
            }
            return;
        }
        if self.can_write(cx) {
            self.add_files(paths, cx);
            self.focus_editor(window, cx);
        }
    }

    /// Where the agent works, whether it's trusted there, and how much it has used.
    pub(super) fn status_line(&self, cx: &mut Context<Self>) -> Div {
        let host = self.host(cx);
        let folder = self.folder(cx).filter(|_| self.start.is_none());
        let entry = self.hosts.read(cx).entry(&self.key);
        let is_chat = entry.is_some_and(Entry::is_chat);
        let folder = folder.map(|folder| {
            let whole = host.paths.show(&folder);
            // Nobody has chosen that one.
            let short = match is_chat {
                true => "Folder of this chat".to_owned(),
                false => words::short_path(whole.clone(), LONGEST_PATH),
            };
            // If there's little room, the path is what people miss the least.
            let short = div().min_w_0().truncate().child(short);
            if let Some(place) = host.place() {
                let line = div()
                    .id("folder")
                    .flex_shrink(FIRST)
                    .min_w_0()
                    .px(cx.space(0.4))
                    .child(short);
                let line = line.tooltip(explain(format!("{whole} on {place}")));
                return line.into_any_element();
            }
            let button = Button::new("folder").ghost().xsmall().child(short);
            let button = button.tooltip(format!("Open {whole}"));
            let button = button.on_click(commands::run(commands::OpenFolder));
            button.flex_shrink(FIRST).min_w_0().into_any_element()
        });
        let extra = self.extra(cx);
        let asks = self.asks(cx);
        let context = extra.context.map(|context| {
            let share = context.used as f32 / context.limit.max(1) as f32;
            let (used, limit) = (words::tokens(context.used), words::tokens(context.limit));
            div()
                .id("context")
                .tooltip(explain(
                    "When it's full, Sepulkit clears old outputs. The agent can read them again.",
                ))
                .min_w_0()
                .flex()
                .items_center()
                .gap(cx.space(0.45))
                .child(meter(share, cx).flex_shrink(FIRST).min_w_0())
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(format!("{used} of {limit} tokens")),
                )
        });
        let cost = extra.cost.as_ref().map(|cost| {
            div()
                .id("cost")
                .flex_none()
                .pl(cx.space(0.6))
                .tooltip(explain(explain_cost(
                    cost,
                    extra.cost_of_keeping.as_ref(),
                    extra.use_of_keeping.as_ref(),
                )))
                .child(cost.words())
        });
        let line = div()
            .w_full()
            .h(cx.space(2.0))
            .pt(cx.space(0.4))
            .px(cx.space(0.3))
            .flex()
            .items_center()
            .gap(cx.space(0.4))
            .text_size(cx.smaller())
            .text_color(cx.quiet())
            .children(folder)
            .children(asks)
            .child(div().flex_1());
        let Some(together) = &extra.together else {
            return line.children(context).children(cost);
        };
        let words = div().min_w_0().truncate().child(together.words());
        let together = div()
            .id("together")
            .min_w_0()
            .pl(cx.space(0.6))
            .tooltip(explain(explain_together(together)))
            .child(words);
        // Half of a number would be misleading. So whatever has no room goes to a line below, and that one is out of
        // sight: first how full the context is, and then what only this session has cost. Before that, the path
        // makes room. This gets a tiny bit narrower with it, and the gap before the last `div` makes up for that.
        let whole = |it| div().h_full().min_w_0().flex().items_center().child(it);
        let used = div()
            .h_full()
            .min_w_0()
            .flex()
            .flex_row_reverse()
            .flex_wrap()
            .content_start()
            .gap(cx.space(0.4))
            .overflow_hidden()
            .child(whole(together.into_any_element()))
            .children(cost.map(|cost| whole(cost.into_any_element())))
            .children(context.map(|context| whole(context.into_any_element())))
            .child(div());
        line.child(used)
    }
}

/// `kept` is a part of what the session has cost, and `used` is what has come of that.
fn explain_cost(cost: &Cost, kept: Option<&Cost>, used: Option<&UseOfKeeping>) -> String {
    let mut text = "What this session has cost so far.".to_owned();
    if let Some(kept) = kept {
        let kept = kept.words();
        text.push_str(&format!(
            " {kept} of that kept the conversation in the model's cache while you were away"
        ));
        match used {
            None => text.push_str(", so that your next question costs less."),
            Some(used) => text.push_str(&format!(".{}", explain_use(used))),
        }
    }
    if cost.is_estimate {
        text.push_str(
            " A part of it is an estimate: when the model has to end a reply early for a message of \
             yours, nobody says what that reply has cost.",
        );
    }
    text
}

fn explain_use(used: &UseOfKeeping) -> String {
    let times = |count| match count {
        1 => "Once".to_owned(),
        2 => "Twice".into(),
        _ => format!("{count} times"),
    };
    let which = |verb: &str, cost: &Option<Cost>| {
        let words = cost.as_ref().map(Cost::words);
        words.map_or_else(String::new, |cost| format!(", which has {verb} {cost}"))
    };
    let mut text = String::new();
    if used.helped > 0 {
        let (times, saved) = (times(used.helped), which("saved", &used.saved));
        text.push_str(&format!(
            " {times}, it was still there when you came back{saved}."
        ));
    }
    if used.in_vain > 0 {
        let (times, lost) = (times(used.in_vain), which("cost", &used.cost_in_vain));
        text.push_str(&format!(" {times}, it was for nothing{lost}."));
    }
    if let Some(cost) = &used.cost_for_next {
        let cost = cost.words();
        text.push_str(&format!(
            " For your next question, it has cost {cost} so far."
        ));
    }
    text
}

fn explain_together(together: &Together) -> String {
    let mut text = format!(
        "{} since you last said something here, for this session and for all others that work for it.",
        together.cost.words()
    );
    if together.is_more {
        text.push_str(
            " An agent on another device works for it, too. What that one uses isn't known here, so it \
             comes on top.",
        );
    }
    text
}

/// How full something is. That's never a reason to worry, so it has no colour.
fn meter(share: f32, cx: &App) -> Div {
    let theme = cx.theme();
    let full = div()
        .h_full()
        .w(relative(share.clamp(0.0, 1.0)))
        .rounded_full()
        .bg(theme.muted_foreground);
    div()
        .w(cx.space(2.6))
        .h(px(4.0))
        .rounded_full()
        .overflow_hidden()
        .bg(theme.border)
        .child(full)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn the_cost_says_what_it_was_for() {
        let cost = |more: Value| -> Cost {
            let mut cost = json!({ "nanos": 4_000_000_000_u64, "unit": "copilot_ai_credit" });
            cost["isEstimate"] = more;
            serde_json::from_value(cost).unwrap()
        };
        let (exact, about) = (cost(false.into()), cost(true.into()));
        let text = explain_cost(&exact, None, None);
        assert_eq!(text, "What this session has cost so far.");
        let text = explain_cost(&about, Some(&exact), None);
        assert!(text.contains(". 4 credits of that kept"), "{text}");
        assert!(
            text.contains(
                " away, so that your next question costs less. A part of it is an estimate"
            ),
            "{text}"
        );

        let used = UseOfKeeping {
            helped: 1,
            saved: Some(about),
            in_vain: 3,
            cost_in_vain: Some(exact.clone()),
            cost_for_next: Some(exact.clone()),
        };
        let text = explain_cost(&exact, Some(&exact), Some(&used));
        let expected = " away. Once, it was still there when you came back, which has saved about 4 credits. \
                        3 times, it was for nothing, which has cost 4 credits. For your next question, it has cost \
                        4 credits so far.";
        assert!(text.ends_with(expected), "{text}");
        // Nobody knows what that model costs.
        let used = UseOfKeeping {
            helped: 2,
            ..UseOfKeeping::default()
        };
        let text = explain_cost(&exact, Some(&exact), Some(&used));
        let expected = " away. Twice, it was still there when you came back.";
        assert!(text.ends_with(expected), "{text}");
    }
}
