//! What a new user says once: whether a host may do something by itself that costs something, see
//! [`sepulkit_link::choices`]. It's on pages where nobody works yet, and nothing waits for an answer.

use std::time::Instant;

use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, FontWeight, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Subscription, Window,
    component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, button::Button},
    div,
    prelude::FluentBuilder as _,
    relative,
};
use sepulkit_link::choices::{Choices, Question, What};
use sepulkit_transcript::guard::PAUSE;

use super::{
    hosts::{Changed, Hosts},
    look::Look as _,
};
use crate::{host::News, key::HostId};

pub struct FirstRun {
    hosts: Entity<Hosts>,
    host: HostId,
    /// The user has answered these, but the host may not know that yet.
    answered: Vec<What>,
    /// Why an answer doesn't count.
    problem: Option<SharedString>,
    _subscription: Subscription,
}

impl FirstRun {
    pub fn new(hosts: Entity<Hosts>, host: HostId, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe(&hosts, |this, _, changed: &Changed, cx| {
            let is_news = matches!(changed.news, News::About | News::Connection | News::Device);
            if is_news && changed.host == this.host {
                cx.notify();
            }
        });
        Self {
            hosts,
            host,
            answered: Vec::new(),
            problem: None,
            _subscription: subscription,
        }
    }

    /// `None` if the user can't say anything about them at the moment.
    fn choices<'a>(&self, cx: &'a App) -> Option<&'a Choices> {
        let host = self.hosts.read(cx).get(&self.host);
        let can_answer = host.can_change() && host.is_there(Instant::now());
        host.about.as_ref().filter(|_| can_answer)?.choices.as_ref()
    }

    /// Whether a page should leave room for this. That's also so before anybody knows what it
    /// costs, and after the last answer. Otherwise, the rest of the page would jump.
    pub fn needs_room(&self, cx: &App) -> bool {
        let choices = self.choices(cx);
        let is_open = |what| choices.is_some_and(|choices| choices.of(what).is_open());
        let needs_room = |what| is_open(what) || self.answered.contains(&what);
        What::ALL.into_iter().any(needs_room)
    }

    fn questions(&self, cx: &App) -> Vec<Question> {
        let on = self.hosts.read(cx).get(&self.host).on();
        let choices = self.choices(cx);
        let mut questions = choices.map_or_else(Vec::new, |choices| choices.questions(&on));
        questions.retain(|question| !self.answered.contains(&question.what));
        questions
    }

    fn answer(&mut self, what: What, is_on: bool, cx: &mut Context<Self>) {
        self.answered.push(what);
        self.problem = None;
        let link = self.hosts.read(cx).get(&self.host).link.clone();
        let done = cx.background_spawn(async move { link.choose(what, is_on).await });
        cx.spawn(async move |this, cx| {
            if let Err(problem) = done.await {
                let _ = this.update(cx, |this, cx| {
                    this.answered.retain(|it| *it != what);
                    this.problem = Some(problem.to_string().into());
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    /// Something can come just where somebody is clicking, and a click on a window in the
    /// background may only be there to change that. So the buttons only count after a pause, as
    /// those of an approval do.
    fn is_ready(questions: &[Question], window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !window.is_window_active() || window.has_active_dialog(cx) {
            return false;
        }
        let names = questions.iter().map(|question| question.what.name());
        let names: Vec<&str> = names.collect();
        // This is only there as long as the same questions are on the screen.
        let is_ready = window.use_keyed_state(names.join(" "), cx, |_, cx| {
            cx.spawn(async move |is_ready, cx| {
                cx.background_executor().timer(PAUSE).await;
                let _ = is_ready.update(cx, |is_ready, cx| {
                    *is_ready = true;
                    cx.notify();
                });
            })
            .detach();
            false
        });
        *is_ready.read(cx)
    }

    fn show(question: Question, is_ready: bool, cx: &mut Context<Self>) -> Div {
        let what = question.what;
        let buttons = [question.advice, !question.advice].map(|is_on| {
            let advised = match is_on == question.advice {
                true => " (recommended)",
                false => "",
            };
            Button::new((what.name(), usize::from(is_on)))
                .outline()
                .small()
                .label(format!("{}{advised}", what.answer(is_on)))
                .disabled(!is_ready)
                .on_click(cx.listener(move |this, _, _, cx| this.answer(what, is_on, cx)))
        });
        div()
            .p(cx.space(0.9))
            .flex()
            .flex_col()
            .gap(cx.space(0.5))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(question.title),
            )
            .child(
                div()
                    .text_size(cx.small())
                    .line_height(relative(1.5))
                    .child(question.text),
            )
            .child(
                div()
                    .pt(cx.space(0.2))
                    .flex()
                    .flex_wrap()
                    .gap(cx.space(0.5))
                    .children(buttons),
            )
    }
}

impl Render for FirstRun {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let questions = self.questions(cx);
        if questions.is_empty() {
            return div();
        }
        let is_ready = Self::is_ready(&questions, window, cx);
        let end = match questions.len() {
            1 => {
                "Without an answer, this stays off. You can change it in the settings at any time."
            }
            _ => {
                "Without an answer, both stay off. You can change them in the settings at any time."
            }
        };
        let problem = self.problem.clone();
        let questions = questions.into_iter().enumerate();
        let questions: Vec<Div> = questions
            .map(|(index, question)| {
                let border = cx.theme().border;
                Self::show(question, is_ready, cx)
                    .when(index > 0, |it| it.border_t_1().border_color(border))
            })
            .collect();
        let theme = cx.theme();
        let line = || {
            div()
                .px(cx.space(0.9))
                .pb(cx.space(0.8))
                .text_size(cx.small())
        };
        div()
            .w_full()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
            .children(questions)
            .children(problem.map(|problem| line().text_color(theme.danger).child(problem)))
            .child(line().text_color(cx.quiet()).child(end))
    }
}
