//! Where the user changes an automation. It's above the page with all of them.

use std::{collections::HashMap, time::Instant};

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, Entity, EventEmitter, FontWeight, Global,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Subscription, WeakEntity, Window,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        input::{
            IndentInline, Input, InputEvent, InputState, OutdentInline, Textarea, TextareaState,
        },
    },
    div,
};
use jiff::Zoned;
use sepulkit_link::{
    automations::{EntryExtra, Standing, difference, standing},
    extension::Cost,
};
use sepulkit_transcript::safe;

use super::{AutomationsPage, TRYING, failure, quiet, tell};
use crate::{
    automations::{Field, Key, Mistake, Texts, pays_in_dollars, said},
    devices::plain,
    view::{hosts::Hosts, look::Look as _},
};

/// How many lines a prompt has room for before it scrolls.
const LINES_OF_PROMPT: (usize, usize) = (3, 10);
const LINES_OF_LOOK: (usize, usize) = (1, 5);

/// What users have written, and what wasn't saved when the dialog was closed. It's there again when they come
/// back, also after the page was closed.
#[derive(Default)]
struct Unsaved(HashMap<Key, Draft>);

struct Draft {
    /// What was in the fields before they've written it.
    before: Texts,
    texts: Texts,
    /// Why its host didn't want it.
    why: Option<SharedString>,
}

impl Global for Unsaved {}

impl Unsaved {
    /// This is what has come of a change that was still being saved when the dialog was closed.
    fn settle(&mut self, key: &Key, saved: &Texts, problem: Option<SharedString>) {
        let Some(draft) = self.0.get_mut(key) else {
            return;
        };
        match problem {
            Some(_) => draft.why = problem,
            None if draft.texts == *saved => drop(self.0.remove(key)),
            // The user has written more while it was being saved.
            None => draft.before.clone_from(saved),
        }
    }
}

const IS_BACK: &str = "You hadn't saved this the last time. “Cancel” forgets it.";
const HAS_MORE: &str = "It's saved, except for what you've written since then.";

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
    /// It has stopped by itself, so whoever changes something wants it to go on. Not if it has lost its session,
    /// because nothing in here gives it another one.
    has_stopped: bool,
    /// It has shared the limit of another one until now, and the user wants to give it one of its own.
    gives_limit: bool,
    /// What the user sees as long as its host is busy with the change.
    saving: Option<&'static str>,
    mistakes: Vec<Mistake>,
    /// What only its host can say.
    problem: Option<SharedString>,
    /// What there's to know about the texts if there's no problem.
    note: Option<&'static str>,
    /// The user has closed it, or it's saved.
    is_closed: bool,
    _subscriptions: Vec<Subscription>,
}

impl Change {
    /// If it's `about_limit`, the user begins there.
    pub fn open(
        hosts: &Entity<Hosts>,
        page: &WeakEntity<AutomationsPage>,
        key: &Key,
        about_limit: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let host = hosts.read(cx).get(&key.host);
        let Some(entry) = host.automation(&key.automation) else {
            return;
        };
        let on = host.on();
        let before = Texts::of(entry, &Zoned::now());
        let extra = EntryExtra::of(entry);
        let has_stopped = extra.problem.is_some() && extra.lost_session.is_none();
        let shares_limit = matches!(standing(entry), Standing::AtLimit(Some(_)));
        let title = format!("Change “{}”{on}", safe::title(&before.name));
        let draft = cx.default_global::<Unsaved>().0.remove(key);
        let (texts, problem) = draft.map_or_else(
            || (before.clone(), None),
            |draft| (draft.texts.over(&draft.before, &before), draft.why),
        );
        let is_back = texts != before;
        let below = (hosts.clone(), page.clone());
        let page = cx.new(|cx| Self {
            has_stopped,
            gives_limit: about_limit && shares_limit,
            problem: problem.filter(|_| is_back),
            note: is_back.then_some(IS_BACK),
            ..Self::new(below, key.clone(), before, &texts, window, cx)
        });
        let limit = page.read(cx).limit.clone();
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
        if about_limit {
            limit.update(cx, |limit, cx| {
                limit.focus(window, cx);
                limit.select_all(window, cx);
            });
        }
    }

    /// `texts` are what's in the fields at first.
    fn new(
        (hosts, page): (Entity<Hosts>, WeakEntity<AutomationsPage>),
        key: Key,
        before: Texts,
        texts: &Texts,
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
        let name = line(&texts.name, window, cx);
        let when = line(&texts.when, window, cx);
        let limit = line(&texts.limit, window, cx);
        let prompt = cx.new(|cx| {
            let (least, most) = LINES_OF_PROMPT;
            let mut field = TextareaState::new(window, cx).auto_grow(least, most);
            field.set_value(texts.prompt.clone(), window, cx);
            field
        });
        let has_look = !before.look.is_empty() || !texts.look.is_empty();
        let look = has_look.then(|| {
            cx.new(|cx| {
                let (least, most) = LINES_OF_LOOK;
                let field = TextareaState::new(window, cx).auto_grow(least, most);
                // It's mostly a single line, so Enter saves, and Shift+Enter begins another one.
                let mut field = field.submit_on_enter(true);
                field.set_value(texts.look.clone(), window, cx);
                field
            })
        });
        let mut subscriptions = vec![
            Self::listen(&name, Field::Name, window, cx),
            Self::listen(&prompt, Field::Prompt, window, cx),
            Self::listen(&when, Field::When, window, cx),
            Self::listen(&limit, Field::Limit, window, cx),
        ];
        let look_too = look.as_ref();
        subscriptions.extend(look_too.map(|it| Self::listen(it, Field::Look, window, cx)));
        // A click on a notification closes all dialogs, and doesn't ask them.
        subscriptions.push(cx.on_release(|this, cx| {
            if !this.is_closed {
                this.keep(cx);
            }
        }));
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
            has_stopped: false,
            gives_limit: false,
            saving: None,
            mistakes: Vec::new(),
            problem: None,
            note: None,
            is_closed: false,
            _subscriptions: subscriptions,
        }
    }

    fn listen<T: EventEmitter<InputEvent>>(
        input: &Entity<T>,
        field: Field,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(input, window, move |this, _, event, window, cx| {
            this.hear(field, event, window, cx);
        })
    }

    fn hear(
        &mut self,
        field: Field,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            // The user has read what was wrong. And what's below the times says what they mean.
            InputEvent::Change => {
                self.mistakes.retain(|it| it.field != field);
                (self.problem, self.note) = (None, None);
                cx.notify();
            }
            // In the prompt, only Ctrl+Enter saves. In the other fields, Enter is a key of the dialog.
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

    /// What the user has written is there again the next time.
    fn keep(&mut self, cx: &mut App) {
        self.is_closed = true;
        let texts = self.texts(cx);
        if texts != self.before {
            let draft = Draft {
                before: self.before.clone(),
                texts,
                why: self.problem.clone(),
            };
            let Unsaved(all) = cx.default_global();
            all.insert(self.key.clone(), draft);
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.keep(cx);
        if let Some(saving) = self.saving {
            let key = self.key.clone();
            let _ = self
                .page
                .update(cx, |page, cx| page.is_saving(key, saving, cx));
        }
    }

    /// The button for that. As long as nothing is being saved, it says that the user doesn't want any of it.
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.saving {
            Some(_) => self.close(cx),
            None => self.is_closed = true,
        }
        window.close_dialog(cx);
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving.is_some() {
            return;
        }
        (self.problem, self.note) = (None, None);
        self.mistakes.clear();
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
        if let Err(mistakes) = texts.apply(&self.before, &mut new, &Zoned::now()) {
            self.mistakes = mistakes;
            return;
        }
        new.enabled |= self.has_stopped;
        if new == entry.definition && !self.gives_limit {
            self.is_closed = true;
            return window.close_dialog(cx);
        }
        let mut changes = difference(&entry.definition, new);
        if self.gives_limit {
            // Whatever the user saves gives it one of its own, also with the same number as before.
            changes.enabled = Some(true);
        }
        let name = format!("“{}”{}", safe::title(&self.before.name), host.on());
        let (link, automation) = (host.link.clone(), self.key.automation.clone());
        let change = async move { link.change_automation(&automation, changes).await };
        let change = cx.background_spawn(change);
        self.saving = Some(match texts.has_new_look(&self.before) {
            true => TRYING,
            false => "Saving…",
        });
        let (hosts, page, key) = (self.hosts.clone(), self.page.clone(), self.key.clone());
        let saving = cx.spawn_in(window, async move |this, cx| {
            let problem = change.await.err();
            let problem = problem.map(|it| SharedString::from(plain(&said(&it.to_string()))));
            let is_open = this.update_in(cx, |this, window, cx| {
                if !this.is_closed {
                    this.has_saved(&texts, problem.clone(), window, cx);
                    return true;
                }
                false
            });
            // If the user hasn't waited for it, the page below says what has come of it.
            let problem = problem.filter(|_| !is_open.as_ref().is_ok_and(|is_open| *is_open));
            if !is_open.unwrap_or(false) {
                let _ = cx.update(|_, cx| {
                    let unsaved = cx.default_global::<Unsaved>();
                    unsaved.settle(&key, &texts, problem.clone());
                });
            }
            let shown = page.update(cx, |page, cx| {
                page.has_saved(key.clone(), problem.clone(), cx);
            });
            if let (Err(_), Some(problem)) = (shown, problem) {
                let title = format!("The automation {name} hasn't changed");
                let _ = cx.update(|window, cx| tell(&hosts, key, title, problem, window, cx));
            }
        });
        // A new command may look for two minutes, and somebody has to hear if it doesn't work.
        saving.detach();
    }

    /// Its host has saved these `texts`, or there was a problem.
    fn has_saved(
        &mut self,
        texts: &Texts,
        problem: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.saving = None;
        if problem.is_none() {
            self.before.clone_from(texts);
            (self.has_stopped, self.gives_limit) = (false, false);
            // The user may have gone on writing.
            match self.texts(cx) == *texts {
                true => {
                    self.is_closed = true;
                    window.close_dialog(cx);
                }
                false => self.note = Some(HAS_MORE),
            }
        }
        self.problem = problem;
        cx.notify();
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

/// `below` is a hint, or what's wrong.
fn field(title: &'static str, field: impl IntoElement, below: Option<AnyElement>, cx: &App) -> Div {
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
        .children(below)
}

impl Change {
    /// What's below a field.
    fn below(&self, field: Field, hint: Option<SharedString>, cx: &App) -> Option<AnyElement> {
        let mistake = self.mistakes.iter().find(|it| it.field == field);
        match mistake {
            Some(Mistake { text, .. }) => {
                let id = ("mistake", field as usize).into();
                Some(failure(id, &text.clone().into(), cx))
            }
            None => hint.map(|hint| quiet(hint, cx).into_any_element()),
        }
    }
}

impl Render for Change {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        const NAME: &str = "Name";
        const PROMPT: &str = "What the agent should do";
        const WHEN: &str = "When";
        const LOOK: &str = "Only if this command prints something new";
        const LIMIT: &str = "At most";
        const OTHERS: &str = "For everything else, such as the folder or the model, tell an agent.";

        let host = self.hosts.read(cx).get(&self.key.host);
        let entry = host.automation(&self.key.automation);
        let in_dollars = entry.is_some_and(|entry| pays_in_dollars(entry, host));
        let hint = entry.map(|entry| {
            let texts = self.texts(cx);
            texts.hint(&self.before, entry, &Zoned::now()).into()
        });
        let limit = self.limit.read(cx).value().trim().parse();
        let about_limit = match limit {
            Ok(limit) if in_dollars => {
                let dollars = Cost::limit(limit, true);
                format!("credits a day, which is {dollars}. If it's empty, there's no limit.")
            }
            _ => "credits a day. If it's empty, there's no limit.".to_owned(),
        };
        let name = Input::new(&self.name).small().aria_label(NAME);
        let prompt = Textarea::new(&self.prompt).small().aria_label(PROMPT);
        let when = Input::new(&self.when).small().aria_label(WHEN);
        let mono = cx.theme().mono_font_family.clone();
        let look = self.look.as_ref().map(|look| {
            let look = Textarea::new(look).small().aria_label(LOOK);
            let hint = "If it's empty, the agent starts every time.";
            let hint = self.below(Field::Look, Some(hint.into()), cx);
            field(LOOK, lines(look.font_family(mono)), hint, cx)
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
            .child(quiet(about_limit, cx));
        let save = Button::new("save-automation")
            .small()
            .primary()
            .label(self.saving.unwrap_or(match self.has_stopped {
                true => "Save and go on",
                false => "Save",
            }))
            .disabled(self.saving.is_some())
            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx)));
        let cancel = Button::new("cancel-automation")
            .small()
            .ghost()
            // The host is at it already.
            .label(match self.saving {
                Some(_) => "Close",
                None => "Cancel",
            })
            .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx)));
        let problem = self.problem.as_ref();
        let problem = problem.map(|it| failure("why-not-saved".into(), it, cx));
        let note = self.note.map(|note| quiet(note, cx).into_any_element());
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(cx.space(0.9))
            .text_size(cx.theme().font_size)
            .child(field(NAME, name, self.below(Field::Name, None, cx), cx))
            .child(field(
                PROMPT,
                lines(prompt),
                self.below(Field::Prompt, None, cx),
                cx,
            ))
            .child(field(WHEN, when, self.below(Field::When, hint, cx), cx))
            .children(look)
            .child(field(LIMIT, limit, self.below(Field::Limit, None, cx), cx))
            .children(problem.or(note))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(cx.space(0.5))
                    .child(quiet(OTHERS, cx).flex_1().min_w_0())
                    .child(cancel)
                    .child(save),
            )
    }
}
