//! Where the user changes an automation. It's above the page with all of them.

use std::time::Instant;

use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, WeakEntity, Window,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        input::{
            IndentInline, Input, InputEvent, InputState, OutdentInline, Textarea, TextareaState,
        },
        notification::Notification,
    },
    div,
};
use jiff::Zoned;
use sepulkit_link::automations::{EntryExtra, difference};
use sepulkit_transcript::safe;

use super::{AutomationsPage, failure, quiet};
use crate::{
    automations::{Key, Texts},
    devices::plain,
    view::{hosts::Hosts, look::Look as _},
};

/// How many lines a prompt has room for before it scrolls.
const LINES_OF_PROMPT: (usize, usize) = (3, 10);
const LINES_OF_LOOK: (usize, usize) = (1, 5);

pub struct Change {
    hosts: Entity<Hosts>,
    /// The page below this one.
    page: WeakEntity<AutomationsPage>,
    key: Key,
    /// What was in the fields at first.
    before: Texts,
    name: Entity<InputState>,
    prompt: Entity<TextareaState>,
    when: Entity<InputState>,
    /// Only if it has one. Adding one is something for an agent.
    look: Option<Entity<TextareaState>>,
    limit: Entity<InputState>,
    /// It has stopped by itself, so whoever changes something wants it to go on.
    has_stopped: bool,
    is_saving: bool,
    problem: Option<SharedString>,
    /// The user has closed it.
    is_closed: bool,
    _subscriptions: Vec<Subscription>,
}

impl Change {
    pub fn open(
        hosts: &Entity<Hosts>,
        page: &WeakEntity<AutomationsPage>,
        key: &Key,
        window: &mut Window,
        cx: &mut App,
    ) {
        let host = hosts.read(cx).get(&key.host);
        let Some(entry) = host.automation(&key.automation) else {
            return;
        };
        let on = host.on();
        let before = Texts::of(entry, &Zoned::now());
        let has_stopped = EntryExtra::of(entry).problem.is_some();
        let title = format!("Change “{}”{on}", safe::title(&before.name));
        let below = (hosts.clone(), page.clone());
        let page = cx.new(|cx| Self::new(below, key.clone(), before, has_stopped, window, cx));
        window.open_dialog(cx, move |dialog, _, cx| {
            let width = cx.space(40.0);
            let (save, close) = (page.clone(), page.clone());
            dialog
                .title(title.clone())
                .width(width)
                // A click next to it would throw away what the user has written.
                .overlay_closable(false)
                .on_ok(move |_, window, cx| {
                    save.update(cx, |page, cx| page.save(window, cx));
                    // It closes once it's saved.
                    false
                })
                .on_close(move |_, _, cx| close.update(cx, |page, cx| page.close(cx)))
                .child(page.clone())
        });
    }

    fn new(
        (hosts, page): (Entity<Hosts>, WeakEntity<AutomationsPage>),
        key: Key,
        before: Texts,
        has_stopped: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let line = |text: &str, window: &mut Window, cx: &mut Context<Self>| {
            let text = text.to_owned();
            cx.new(|cx| {
                let mut field = InputState::new(window, cx);
                field.set_value(text, window, cx);
                field
            })
        };
        let name = line(&before.name, window, cx);
        let when = line(&before.when, window, cx);
        let limit = line(&before.limit, window, cx);
        let lines = |text: &str, (least, most), window: &mut Window, cx: &mut Context<Self>| {
            let text = text.to_owned();
            cx.new(|cx| {
                let mut field = TextareaState::new(window, cx).auto_grow(least, most);
                field.set_value(text, window, cx);
                field
            })
        };
        let prompt = lines(&before.prompt, LINES_OF_PROMPT, window, cx);
        let look =
            (!before.look.is_empty()).then(|| lines(&before.look, LINES_OF_LOOK, window, cx));
        let mut subscriptions = vec![
            cx.subscribe_in(&name, window, Self::hear),
            cx.subscribe_in(&prompt, window, Self::hear),
            cx.subscribe_in(&when, window, Self::hear),
            cx.subscribe_in(&limit, window, Self::hear),
        ];
        let look_too = look.as_ref();
        subscriptions.extend(look_too.map(|look| cx.subscribe_in(look, window, Self::hear)));
        Self {
            hosts,
            page,
            key,
            before,
            name,
            prompt,
            when,
            look,
            limit,
            has_stopped,
            is_saving: false,
            problem: None,
            is_closed: false,
            _subscriptions: subscriptions,
        }
    }

    fn hear<T>(
        &mut self,
        _: &Entity<T>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            // What's below the times says what they mean.
            InputEvent::Change => cx.notify(),
            // In a field with several lines, only Ctrl+Enter can save. Without Ctrl, it's a key of the
            // dialog.
            InputEvent::PressEnter {
                secondary: true, ..
            } => self.save(window, cx),
            _ => {}
        }
    }

    fn texts(&self, cx: &App) -> Texts {
        let look = self.look.as_ref();
        let look = look.map(|look| look.read(cx).value().to_string());
        Texts {
            name: self.name.read(cx).value().to_string(),
            prompt: self.prompt.read(cx).value().to_string(),
            when: self.when.read(cx).value().to_string(),
            look: look.unwrap_or_default(),
            limit: self.limit.read(cx).value().to_string(),
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.is_closed = true;
        if self.is_saving {
            let key = self.key.clone();
            let _ = self.page.update(cx, |page, cx| page.is_saving(key, cx));
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_saving {
            return;
        }
        self.problem = None;
        cx.notify();
        let host = self.hosts.read(cx).get(&self.key.host);
        if let Some(refusal) = host.refusal(Instant::now()) {
            self.problem = Some(refusal.into());
            return;
        }
        let Some(entry) = host.automation(&self.key.automation) else {
            self.problem = Some("This automation isn't there any more.".into());
            return;
        };
        let mut new = entry.definition.clone();
        let texts = self.texts(cx);
        if let Err(problem) = texts.apply(&self.before, &mut new, &Zoned::now()) {
            self.problem = Some(problem.into());
            return;
        }
        new.enabled |= self.has_stopped;
        if new == entry.definition {
            return window.close_dialog(cx);
        }
        let changes = difference(&entry.definition, new);
        let (link, automation) = (host.link.clone(), self.key.automation.clone());
        let change = async move { link.change_automation(&automation, changes).await };
        let change = cx.background_spawn(change);
        self.is_saving = true;
        let (page, key) = (self.page.clone(), self.key.clone());
        let saving = cx.spawn_in(window, async move |this, cx| {
            let problem = change.await.err();
            let problem = problem.map(|it| SharedString::from(plain(&it.to_string())));
            let is_open = this.update_in(cx, |this, window, cx| {
                this.is_saving = false;
                if this.is_closed {
                    return false;
                }
                this.problem = problem.clone();
                if problem.is_none() {
                    window.close_dialog(cx);
                }
                cx.notify();
                true
            });
            if is_open.unwrap_or(false) {
                return;
            }
            // The user hasn't waited for it. So the page below says what has come of it.
            let shown = page.update(cx, |page, cx| page.has_saved(key, problem.clone(), cx));
            if let (Err(_), Some(problem)) = (shown, problem) {
                let _ = cx.update(|window, cx| {
                    window.push_notification(Notification::error(problem), cx);
                });
            }
        });
        // A new command may look for two minutes, and somebody has to hear if it doesn't work.
        saving.detach();
    }
}

/// In a field with several lines, Tab would write one.
fn lines(field: Textarea) -> Div {
    div()
        .w_full()
        .capture_action(|_: &IndentInline, window, cx| {
            cx.stop_propagation();
            window.focus_next(cx);
        })
        .capture_action(|_: &OutdentInline, window, cx| {
            cx.stop_propagation();
            window.focus_prev(cx);
        })
        .child(field)
}

fn field(
    title: &'static str,
    field: impl IntoElement,
    hint: Option<SharedString>,
    cx: &App,
) -> Div {
    let title = div()
        .text_size(cx.small())
        .font_weight(FontWeight::MEDIUM)
        .child(title);
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(cx.space(0.3))
        .child(title)
        .child(field)
        .children(hint.map(|hint| quiet(hint, cx)))
}

impl Render for Change {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        const NAME: &str = "Name";
        const PROMPT: &str = "What the agent should do";
        const WHEN: &str = "When";
        const LOOK: &str = "Only if this command prints something new";
        const LIMIT: &str = "At most";

        let host = self.hosts.read(cx).get(&self.key.host);
        let hint = host.automation(&self.key.automation).map(|entry| {
            let texts = self.texts(cx);
            texts.hint(&self.before, entry, &Zoned::now()).into()
        });
        let name = Input::new(&self.name).small().aria_label(NAME);
        let prompt = Textarea::new(&self.prompt).small().aria_label(PROMPT);
        let when = Input::new(&self.when).small().aria_label(WHEN);
        let mono = cx.theme().mono_font_family.clone();
        let look = self.look.as_ref().map(|look| {
            let look = Textarea::new(look).small().aria_label(LOOK);
            let hint = "If it's empty, the agent starts every time.";
            field(LOOK, lines(look.font_family(mono)), Some(hint.into()), cx)
        });
        let limit = div()
            .flex()
            .items_center()
            .gap(cx.space(0.5))
            .child(
                div()
                    .w(cx.space(5.0))
                    .child(Input::new(&self.limit).small().aria_label(LIMIT)),
            )
            .child(quiet("credits a day. If it's empty, there's no limit.", cx));
        let save = Button::new("save-automation")
            .small()
            .primary()
            .label(match (self.is_saving, self.has_stopped) {
                (true, _) => "Saving…",
                (false, true) => "Save and go on",
                (false, false) => "Save",
            })
            .disabled(self.is_saving)
            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx)));
        let cancel = Button::new("cancel-automation")
            .small()
            .ghost()
            // The host is at it already.
            .label(if self.is_saving { "Close" } else { "Cancel" })
            .on_click(|_, window, cx| window.close_dialog(cx));
        let problem = self.problem.as_ref();
        let problem = problem.map(|it| failure("why-not-saved".into(), it, cx));
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(cx.space(0.9))
            .text_size(cx.theme().font_size)
            .child(field(NAME, name, None, cx))
            .child(field(PROMPT, lines(prompt), None, cx))
            .child(field(WHEN, when, hint, cx))
            .children(look)
            .child(field(LIMIT, limit, None, cx))
            .children(problem)
            .child(
                div()
                    .w_full()
                    .flex()
                    .justify_end()
                    .gap(cx.space(0.5))
                    .child(cancel)
                    .child(save),
            )
    }
}
