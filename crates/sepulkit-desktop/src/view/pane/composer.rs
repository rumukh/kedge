//! The box with the editor, its buttons, and the line below.

use std::path::PathBuf;

use ahp_types::state::ModelSelection;
use gpui_kit::{
    App, Context, Div, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _,
    PathPromptOptions, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        menu::{DropdownMenu as _, PopupMenuItem},
    },
    div, px, relative,
};
use sepulkit_editor::File;
use sepulkit_link::extension::{Cost, DEFAULT_CONTEXT};

use super::{Pane, When};
use crate::{
    host,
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

impl Pane {
    /// What Enter does now. An empty editor says it.
    pub(super) fn tell_what_enter_does(&mut self, cx: &mut Context<Self>) {
        let start = self.start.as_ref();
        let on = self.host(cx).on();
        let text = if start.is_some_and(|start| start.read(cx).is_asking(cx)) {
            format!("Alt+Y trusts the folder{on}, with Alt+N the agent asks every time")
        } else if start.is_some() {
            format!("What should the agent do{on}?")
        } else if self.turn(cx).is_none() {
            format!("What's next{on}?")
        } else if self.is_asking(cx) {
            format!(
                "Alt+Y allows it{on}, Alt+N denies it. Or write what the agent should do instead."
            )
        } else {
            "Enter tells the agent now, Alt+Enter after this turn".into()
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
        let model = div()
            .relative()
            .children(self.model_menu(cx))
            .children(has_models.then(|| self.model_button(cx)));
        let send = self.send_buttons(cx);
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
                    .items_center()
                    .gap(cx.space(0.35))
                    .child(add)
                    .child(model)
                    .child(div().flex_1())
                    .children(send),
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
            Some(choice) => describe(&choice, self.host(cx)).into(),
            None => "Choose a model".into(),
        };
        Button::new("model")
            .ghost()
            .small()
            .label(label)
            .dropdown_caret(true)
            .disabled(self.is_locked())
            .tooltip(tip("Choose the model", &commands::ChooseModel))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_models(window, cx)))
    }

    /// While the agent works, they say where a prompt goes.
    fn send_buttons(&self, cx: &mut Context<Self>) -> Vec<Button> {
        let has_prompt = !self.editor.read(cx).is_empty();
        let send = |id: &'static str, when: When| {
            Button::new(id)
                .small()
                .disabled(!has_prompt)
                .on_click(cx.listener(move |this, _, _, cx| this.send_prompt(when, cx)))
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
        let now = send("send", When::Now).primary();
        let later = send("later", When::Later).outline();
        if self.turn(cx).is_none() {
            let icon = Icon::Send.in_button();
            return vec![change.unwrap_or_else(|| now.icon(icon).tooltip("Send  Enter"))];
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
        let when = match self.is_asking(cx) {
            true => "Instead of your answer. The agent won't do what it asks for  Enter",
            false => "The agent gets it before it starts anything else  Enter",
        };
        vec![
            stop,
            later.label("After this turn").tooltip(tip(
                "The agent gets it when it's done",
                &commands::SendLater,
            )),
            now.label("Send now").tooltip(when),
        ]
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
            && start.read(cx).folder().is_none()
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
        let folder = folder.map(|folder| {
            let whole = host.paths.show(&folder);
            let short = words::short_path(whole.clone(), LONGEST_PATH);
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
        let trust = extra.trusted.map(|is_trusted| match host.can_change() {
            true => self.trust_button(is_trusted, cx).into_any_element(),
            false => trust_line(is_trusted, cx).into_any_element(),
        });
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
                .tooltip(explain(explain_cost(extra.cost_of_keeping.as_ref())))
                .child(sepulkit_transcript::words::cost(cost))
        });
        div()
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
            .children(trust)
            .child(div().flex_1())
            .children(context)
            .children(cost)
    }

    fn trust_button(&self, is_trusted: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (icon, label) = trust(is_trusted);
        let this = cx.entity().downgrade();
        let on = self.host(cx).on();
        Button::new("trust")
            .ghost()
            .xsmall()
            .icon(icon.in_button())
            .label(label)
            .dropdown_menu(move |menu, _, _| {
                let explain = match is_trusted {
                    true => format!("The agent works in this folder{on} without asking."),
                    false => format!("The agent asks before every change and every command{on}."),
                };
                let change = match is_trusted {
                    true => "Ask me every time".to_owned(),
                    false => format!("Trust this folder{on}"),
                };
                let this = this.clone();
                let change = PopupMenuItem::new(change).on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.trust(!is_trusted, cx));
                });
                menu.label(explain).separator().item(change)
            })
    }

    pub(super) fn trust(&mut self, is_trusted: bool, cx: &mut Context<Self>) {
        let Some(folder) = self.folder(cx) else {
            return;
        };
        let link = self.host(cx).link.clone();
        self.try_to(async move { link.trust(&folder, is_trusted).await }, cx);
    }
}

/// `kept` is a part of what the session has cost.
fn explain_cost(kept: Option<&Cost>) -> String {
    let mut text = "What this session has cost so far.".to_owned();
    if let Some(kept) = kept {
        let kept = sepulkit_transcript::words::cost(kept);
        text.push_str(&format!(
            " {kept} of that kept the conversation in the model's cache while you were away, so that \
             your next question costs less."
        ));
    }
    text
}

fn trust(is_trusted: bool) -> (Icon, &'static str) {
    match is_trusted {
        true => (Icon::Shield, "Trusted"),
        false => (Icon::ShieldOff, "Asks before changes"),
    }
}

/// The same for whoever can't change it.
fn trust_line(is_trusted: bool, cx: &App) -> Div {
    let (icon, label) = trust(is_trusted);
    div()
        .flex_none()
        .px(cx.space(0.4))
        .flex()
        .items_center()
        .gap(cx.space(0.35))
        .child(icon.show(cx.space(1.0), cx.quiet()))
        .child(label)
}

/// A model, how hard it thinks, and whether it may take long conversations, in words.
pub fn describe(choice: &ModelSelection, host: &host::Host) -> String {
    let model = host.model(&choice.id);
    let name = model.map_or(&choice.id, |model| &model.name);
    let contexts = model.map(host::contexts).unwrap_or_default();
    let context = host::context(choice, &contexts);
    // Only one that may cost more is worth a word.
    let context = context.filter(|context| context.tier != DEFAULT_CONTEXT);
    let context = context.map(|context| context.label.to_lowercase());
    let words = [
        Some(name.clone()),
        host::level(choice).map(str::to_owned),
        context,
    ];
    words.into_iter().flatten().collect::<Vec<_>>().join(" · ")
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
    use serde_json::json;

    use super::*;

    #[test]
    fn the_cost_says_what_it_was_for() {
        assert_eq!(explain_cost(None), "What this session has cost so far.");
        let kept = json!({ "nanos": 4_000_000_000_u64, "unit": "copilot_ai_credit" });
        let kept: Cost = serde_json::from_value(kept).unwrap();
        let text = explain_cost(Some(&kept));
        assert!(text.contains(". 4 credits of that kept"), "{text}");
    }
}
