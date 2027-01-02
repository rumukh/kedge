//! What the user can do with whole sessions: give one another name, and archive or delete one or several.

use std::{cmp::Reverse, collections::BTreeMap, ops::Range, path::Path, rc::Rc};

use futures_util::future::join_all;
use gpui_kit::{
    App, AppContext as _, ClickEvent, Context, Div, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, Styled as _, Subscription, UniformListScrollHandle, Window,
    component::{
        ActiveTheme as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariant, ButtonVariants as _},
        dialog::DialogFooter,
        input::{Input, InputEvent, InputState},
        scroll::Scrollbar,
    },
    div, px, uniform_list,
};
use jiff::Timestamp;

use super::{Frame, all_of};
use crate::{
    key::SessionKey,
    sessions::State,
    several::{self, About, Fate, Files, ONLY_THIS, Question},
    store::Store,
    view::{
        commands,
        files::open_folder,
        list::{boxed, color, indent, sign},
        look::Look as _,
        pane::Pane,
    },
};

/// How high the line of a session in a question is, and for how many there's room without scrolling.
const LINE: f32 = 1.75;
const SHOWN: usize = 7;

/// The title of the session on the screen, while the user changes it.
pub struct Renaming {
    key: SessionKey,
    input: Entity<InputState>,
    _heard: Subscription,
}

impl Frame {
    pub(super) fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.pane().filter(|pane| !pane.read(cx).is_new()) else {
            return;
        };
        let key = pane.read(cx).key.clone();
        // Before the host is there, nobody knows what it's called.
        let Some(title) = pane.read(cx).title(cx) else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx));
        let heard = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                this.end_renaming(true, cx);
                this.focus_pane(window, cx);
            }
            // The user has clicked somewhere else.
            InputEvent::Blur => this.end_renaming(true, cx),
            _ => {}
        });
        input.update(cx, |input, cx| {
            input.set_value(title, window, cx);
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.renaming = Some(Renaming {
            key,
            input,
            _heard: heard,
        });
        cx.notify();
    }

    pub(super) fn end_renaming(&mut self, is_wanted: bool, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        cx.notify();
        let title = renaming.input.read(cx).value().trim().to_owned();
        let pane = self.pane().cloned();
        let pane = pane.filter(|pane| pane.read(cx).key == renaming.key);
        if let Some(pane) = pane
            && is_wanted
            && !title.is_empty()
            && pane.read(cx).title(cx).is_none_or(|old| *old != *title)
        {
            pane.update(cx, |pane, cx| pane.rename(title, cx));
        }
    }

    pub(super) fn title_input(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let renaming = self.renaming.as_ref()?;
        let input = Input::new(&renaming.input).small();
        let title = div()
            .w(cx.space(26.0))
            .occlude()
            .key_context(commands::TITLE)
            .on_action(cx.listener(|this, _: &commands::Leave, window, cx| {
                this.end_renaming(false, cx);
                this.focus_pane(window, cx);
            }))
            .child(input);
        Some(title)
    }

    /// Asks before something happens to these sessions, unless it's harmless. If it's only one, everything below it can
    /// go the same way.
    pub(super) fn ask(
        &mut self,
        fate: Fate,
        keys: Vec<SessionKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.asking = None;
        let hosts = self.hosts.read(cx);
        let all = several::meant(fate, &keys, |id| Some(hosts.get(id)));
        let files = match fate {
            Fate::Delete => Files::find(&all),
            Fate::Archive | Fate::TakeBack => Ok(Files::default()),
        };
        match files {
            Ok(files) => self.ask_with(fate, keys, files, window, cx),
            Err(find) => {
                let find = cx.background_spawn(find);
                // If they want something else in the meantime, they only see one question.
                self.asking = Some(cx.spawn_in(window, async move |this, cx| {
                    let files = find.await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.ask_with(fate, keys, files, window, cx);
                    });
                }));
            }
        }
    }

    fn ask_with(
        &mut self,
        fate: Fate,
        keys: Vec<SessionKey>,
        files: Files,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hosts = self.hosts.read(cx);
        let all = several::meant(fate, &keys, |id| Some(hosts.get(id)));
        let folder = files.only_folder().zip(all.first());
        let folder = folder.and_then(|(uri, (host, _))| {
            let folder = host.paths.folder(uri)?;
            folder.here(&host.id).map(Path::to_owned)
        });
        let (question, keys) = match all.is_empty() {
            true => (self.before_deleting_new(&keys[0], cx), keys),
            false => (
                Question::new(fate, &all, &keys, &files, Timestamp::now()),
                all.iter().map(|(_, entry)| entry.key.clone()).collect(),
            ),
        };
        if question.is_harmless {
            self.decide(fate, &keys, &files, window, cx);
            return self.focus_pane(window, cx);
        }
        let (title, text) = (
            SharedString::from(question.title),
            SharedString::from(question.text),
        );
        let (all, yes) = (Rc::new(question.all), SharedString::from(question.yes));
        let (keys, files) = (Rc::new(keys), Rc::new(files));
        let can_spare = question.can_spare;
        let variant = match fate {
            Fate::Delete => ButtonVariant::Danger,
            Fate::Archive | Fate::TakeBack => ButtonVariant::Primary,
        };
        let (this, scroll) = (cx.weak_entity(), UniformListScrollHandle::new());
        window.open_alert_dialog(cx, move |dialog, _, cx| {
            let (this, keys, files) = (this.clone(), keys.clone(), files.clone());
            // The first so many of them.
            let go_on = Rc::new(move |number: usize, window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| {
                    let keys = &keys[..number.min(keys.len())];
                    this.decide(fate, keys, &files, window, cx);
                });
            });
            // Maybe they want to keep something.
            let look = folder.clone().map(|folder| {
                let look = Button::new("look")
                    .outline()
                    .small()
                    // The keys begin with "Cancel".
                    .tab_index(1)
                    .label("Open this folder");
                let look = look.on_click(move |_, _, cx| open_folder(&folder, cx));
                div().flex().child(look)
            });
            let dialog = dialog
                .title(title.clone())
                .description(text.clone())
                .children(look)
                .children((!all.is_empty()).then(|| list_of(all.clone(), &scroll, cx)));
            if !can_spare {
                return dialog
                    .show_cancel(true)
                    .ok_text(yes.clone())
                    .ok_variant(variant)
                    .on_ok(move |_, window, cx| {
                        go_on(usize::MAX, window, cx);
                        true
                    });
            }
            let button = |id: &'static str, label: SharedString, number: Option<usize>| {
                let go_on = go_on.clone();
                let click = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    window.close_dialog(cx);
                    if let Some(number) = number {
                        go_on(number, window, cx);
                    }
                };
                Button::new(id).label(label).on_click(click)
            };
            let all = button("ok", yes.clone(), Some(usize::MAX)).with_variant(variant);
            let buttons = DialogFooter::new()
                .child(button("cancel", "Cancel".into(), None))
                .child(button("only-this", ONLY_THIS.into(), Some(1)))
                .child(all);
            // Neither of the two answers is so likely that Enter should give it from anywhere.
            dialog.on_ok(|_, _, _| false).footer(buttons)
        });
    }

    /// The host doesn't have it yet, or hasn't told about it.
    fn before_deleting_new(&self, key: &SessionKey, cx: &App) -> Question {
        let mut panes = self.panes.iter().map(|pane| pane.read(cx));
        let pane = panes.find(|pane| pane.key == *key);
        let on = self.hosts.read(cx).get(&key.host).on();
        let text = match pane.is_some_and(Pane::is_new) {
            true => "The agent hasn't got your prompt yet, and it will be gone.",
            false => {
                "The conversation will be gone for good. Files that the agent has changed stay as they \
                 are."
            }
        };
        Question {
            title: match pane.and_then(|pane| pane.title(cx)) {
                Some(title) => format!("Delete “{title}”{on}?"),
                None => format!("Delete this session{on}?"),
            },
            text: text.to_owned(),
            all: Vec::new(),
            yes: "Delete".to_owned(),
            can_spare: false,
            is_harmless: false,
        }
    }

    /// The user has said yes, and also that these files go along.
    fn decide(
        &mut self,
        fate: Fate,
        keys: &[SessionKey],
        files: &Files,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match fate {
            Fate::Delete => self.remove(keys, files, window, cx),
            Fate::Archive => self.archive_all(keys, true, window, cx),
            Fate::TakeBack => self.archive_all(keys, false, window, cx),
        }
        self.list.update(cx, |list, cx| list.end_selecting(cx));
    }

    fn remove(
        &mut self,
        keys: &[SessionKey],
        files: &Files,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_gone = |pane: &Pane| keys.contains(&pane.key);
        let is_shown = self.pane().is_some_and(|pane| is_gone(pane.read(cx)));
        let gone = self.panes.extract_if(.., |pane| is_gone(pane.read(cx)));
        let gone: Vec<Entity<Pane>> = gone.collect();
        self.drafts.retain(|saved| !keys.contains(&saved.session));
        if let Some(store) = cx.try_global::<Store>() {
            keys.iter()
                .for_each(|key| store.remove_draft(key, &key.chat()));
        }
        // Without a pane, it's from the list, so the host has it.
        let only_here = gone.iter().map(|pane| pane.read(cx));
        let only_here = only_here.filter(|pane| !pane.may_exist());
        let only_here: Vec<SessionKey> = only_here.map(|pane| pane.key.clone()).collect();
        let ends: Vec<_> = gone
            .into_iter()
            .map(|pane| pane.update(cx, |pane, cx| pane.give_up(cx)))
            .collect();
        // What's below another one goes first. Otherwise, the list would show it as left over for a moment.
        let mut levels: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for key in keys.iter().filter(|key| !only_here.contains(key)) {
            let host = self.hosts.read(cx).get(&key.host);
            let level = Reverse(host.sessions.level(&key.session));
            let (link, session) = self.link_to(key, cx);
            let one = (link, session, files.folders_on(&key.host));
            levels.entry(level).or_default().push(one);
        }
        if !levels.is_empty() {
            let delete = async move {
                // The host may just be creating one for its first prompt. That has to come first.
                join_all(ends).await;
                let mut result = Ok(());
                for level in levels.into_values() {
                    let level = level.into_iter();
                    let all = level.map(|(link, session, folders)| async move {
                        link.delete(&session, folders).await
                    });
                    result = result.and(all_of(all.collect()).await);
                }
                result
            };
            Self::try_to(delete, window, cx);
        }
        self.tell_unsent(cx);
        self.save_soon(cx);
        if is_shown {
            self.is_empty = true;
            self.list.update(cx, |list, cx| list.set_current(None, cx));
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }
}

/// The sessions that a question is about.
fn list_of(all: Rc<Vec<About>>, scroll: &UniformListScrollHandle, cx: &App) -> Div {
    let count = all.len();
    let line = |it: &About, cx: &App| {
        let color = color(it.state, cx);
        let sign = sign(it.state, cx.space(0.5), color);
        let quiet = it.state != State::Asks;
        let note = it.note.map(|note| {
            div()
                .flex_none()
                .text_size(cx.smaller())
                .text_color(if quiet { cx.quiet() } else { color })
                .child(note)
        });
        div()
            .h(cx.space(LINE))
            .w_full()
            .px(cx.space(0.6))
            .pl(cx.space(0.6 + indent(it.level)))
            .flex()
            .items_center()
            .gap(cx.space(0.5))
            .text_size(cx.small())
            .child(boxed(sign, cx))
            .child(div().flex_1().min_w_0().truncate().child(it.title.clone()))
            .children(note)
    };
    let lines = uniform_list("sessions", count, move |range: Range<usize>, _, cx| {
        let shown = all[range].iter();
        shown.map(|it| line(it, cx)).collect::<Vec<_>>()
    });
    let bar = || {
        let bar = div().absolute().inset_0().left_auto().w(px(12.0));
        bar.child(Scrollbar::vertical(scroll))
    };
    div()
        .relative()
        .py(cx.space(0.3))
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
        .child(
            lines
                .w_full()
                .h(cx.space(LINE) * count.min(SHOWN) as f32)
                .track_scroll(scroll),
        )
        .children((count > SHOWN).then(bar))
}
