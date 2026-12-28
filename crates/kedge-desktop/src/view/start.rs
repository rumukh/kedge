//! The page for a new session: first the folder, then whether the user trusts it. The prompt is
//! below, in the same place as in every other session.

use std::path::PathBuf;

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, Entity, EventEmitter, Focusable, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        input::{Input, InputEvent, InputState},
    },
    div,
    prelude::FluentBuilder as _,
};
use kedge_link::files::real_path;

use super::{
    commands::{self, tip},
    hosts::{Changed, Hosts},
    icon::Icon,
    look::Look as _,
};
use crate::{
    folder::Folder,
    host::{Host, News},
    key::HostId,
    store,
};

/// So many folders fit without scrolling.
const SHOWN: usize = 7;

pub enum Event {
    /// The user has said where. Now comes the prompt.
    Chosen,
    /// Something else that should survive the end of the app.
    Changed,
}

pub struct Start {
    hosts: Entity<Hosts>,
    host: HostId,
    folder: Option<Folder>,
    /// The user doesn't want to trust the folder, at least not now.
    has_declined: bool,
    /// The user trusts it, but the host doesn't know that yet.
    has_trusted: bool,
    /// The first prompt is already on its way to this folder.
    is_locked: bool,
    /// Folders of other sessions, the latest first.
    recent: Vec<Folder>,
    /// The row that Enter takes.
    selected: usize,
    search: Entity<InputState>,
    /// Why what the user has entered isn't a folder.
    problem: Option<SharedString>,
    home: Option<PathBuf>,
    looking: Task<()>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<Event> for Start {}

impl Start {
    pub fn new(
        hosts: Entity<Hosts>,
        host: HostId,
        folder: Option<Folder>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Find a folder, or enter the path of another one")
        });
        let subscriptions = [
            cx.subscribe(&hosts, |this, _, changed: &Changed, cx| {
                if matches!(changed.news, News::List | News::About) {
                    this.look_at_sessions(cx);
                    this.leave_it_to_the_host(cx);
                    cx.notify();
                }
            }),
            cx.subscribe(&search, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    this.selected = 0;
                    this.problem = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.take_selected(cx),
                _ => {}
            }),
        ];
        let mut start = Self {
            hosts,
            host,
            folder,
            has_declined: false,
            has_trusted: false,
            is_locked: false,
            recent: Vec::new(),
            selected: 0,
            search,
            problem: None,
            home: std::env::home_dir(),
            looking: Task::ready(()),
            _subscriptions: subscriptions,
        };
        start.look_at_sessions(cx);
        start
    }

    pub fn folder(&self) -> Option<&Folder> {
        self.folder.as_ref()
    }

    pub fn has_declined(&self) -> bool {
        self.has_declined
    }

    /// As it was before the app was closed.
    pub fn restore(&mut self, saved: &store::Start, cx: &mut Context<Self>) {
        self.has_declined = saved.has_declined;
        self.has_trusted = saved.has_trusted;
        self.leave_it_to_the_host(cx);
        cx.notify();
    }

    /// The folder can't change while the first prompt is on its way to it.
    pub fn set_locked(&mut self, is_locked: bool, cx: &mut Context<Self>) {
        if self.is_locked != is_locked {
            self.is_locked = is_locked;
            cx.notify();
        }
    }

    fn host<'a>(&self, cx: &'a App) -> &'a Host {
        self.hosts.read(cx).get(&self.host)
    }

    fn look_at_sessions(&mut self, cx: &Context<Self>) {
        self.recent = self.host(cx).sessions.folders();
    }

    /// Once the host knows that the folder is trusted, only the host counts. Otherwise, this would
    /// give trust again that the user has taken back somewhere else.
    fn leave_it_to_the_host(&mut self, cx: &mut Context<Self>) {
        let folder = self.folder.as_ref().filter(|_| self.has_trusted);
        if folder.is_some_and(|folder| self.host(cx).trusts(folder)) {
            self.has_trusted = false;
            cx.emit(Event::Changed);
        }
    }

    /// Whether nobody has said yet if the folder is trusted.
    fn is_open(&self, cx: &App) -> bool {
        let folder = self.folder.as_ref();
        let has_answer = self.has_trusted || self.has_declined;
        folder.is_some_and(|folder| !has_answer && !self.host(cx).trusts(folder))
    }

    /// Why nothing can be sent yet.
    pub fn obstacle(&self, cx: &App) -> Option<String> {
        let Some(folder) = &self.folder else {
            return Some("Choose the folder first in which the agent should work.".into());
        };
        self.is_open(cx).then(|| match self.is_asking(cx) {
            true => {
                let (name, on) = (folder.name(), self.host(cx).on());
                format!("Say first whether you trust the folder \"{name}\"{on}.")
            }
            false => "Wait until the host is there. It knows whether you trust this folder.".into(),
        })
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let search = self.search.focus_handle(cx);
        window.focus(&search, cx);
    }

    /// The recent folders that fit to what the user has entered.
    fn found(&self, cx: &Context<Self>) -> Vec<Folder> {
        let search = self.search.read(cx).value().to_lowercase();
        let parts: Vec<&str> = search.split_whitespace().collect();
        let fits = |folder: &&Folder| {
            let path = folder.as_str().to_lowercase();
            parts.iter().all(|part| path.contains(part))
        };
        self.recent
            .iter()
            .filter(fits)
            .take(SHOWN)
            .cloned()
            .collect()
    }

    fn take_selected(&mut self, cx: &mut Context<Self>) {
        let found = self.found(cx).into_iter().nth(self.selected);
        let entered = self.search.read(cx).value().trim().to_owned();
        match found {
            Some(folder) => self.look_for(folder.as_str(), cx),
            None if entered.is_empty() => {}
            None => self.look_for(&entered, cx),
        }
    }

    fn select(&mut self, is_next: bool, cx: &mut Context<Self>) {
        let count = self.found(cx).len();
        self.selected = match is_next {
            true => (self.selected + 1).min(count.saturating_sub(1)),
            false => self.selected.saturating_sub(1),
        };
        cx.notify();
    }

    /// One that the user has found on this computer.
    pub fn take(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.look_for(&folder.to_string_lossy(), cx);
    }

    /// Takes a folder if there's one with this path.
    fn look_for(&mut self, path: &str, cx: &mut Context<Self>) {
        let path = path.trim_matches('"');
        let path = match (path.strip_prefix('~'), &self.home) {
            (Some(rest), Some(home)) => home.join(rest.trim_start_matches(['/', '\\'])),
            _ => PathBuf::from(path),
        };
        self.problem = None;
        self.looking = cx.spawn(async move |this, cx| {
            let look = cx.background_spawn(async move {
                if !path.is_absolute() {
                    return Err("Enter the whole path, for example C:\\work\\website.".to_owned());
                }
                match real_path(&path) {
                    Ok(real) if real.is_dir() => Ok(real),
                    Ok(_) => Err("This is a file. Enter the folder it's in.".into()),
                    Err(_) => Err("There's no such folder.".into()),
                }
            });
            let found = look.await;
            let _ = this.update(cx, |this, cx| {
                match found {
                    Ok(folder) => {
                        this.folder = Some(Folder::from_path(&folder));
                        this.has_declined = false;
                        this.has_trusted = false;
                        cx.emit(Event::Chosen);
                    }
                    Err(problem) => this.problem = Some(problem.into()),
                }
                cx.notify();
            });
        });
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Work in this folder".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(folder) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| this.take(folder, cx));
        })
        .detach();
    }

    fn change_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.folder = None;
        self.has_declined = false;
        self.has_trusted = false;
        self.focus(window, cx);
        cx.emit(Event::Changed);
        cx.notify();
    }

    /// Counts at once. The first prompt makes sure that the host knows it before the agent starts.
    fn trust(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.folder.clone() else {
            return;
        };
        self.has_trusted = true;
        self.problem = None;
        let link = self.hosts.read(cx).get(&self.host).link.clone();
        let done = cx.background_spawn(async move { link.trust(&folder, true).await });
        cx.spawn(async move |this, cx| {
            if let Err(problem) = done.await {
                let _ = this.update(cx, |this, cx| {
                    this.has_trusted = false;
                    this.problem = Some(problem.to_string().into());
                    cx.emit(Event::Changed);
                    cx.notify();
                });
            }
        })
        .detach();
        cx.emit(Event::Chosen);
        cx.notify();
    }

    /// Whether the user has just said so on this page, and the host doesn't know it yet.
    pub fn has_trusted(&self) -> bool {
        self.has_trusted
    }

    /// Whether the user has to say if the folder is trusted. Before the host is there, nobody knows
    /// whether they have already done that.
    pub fn is_asking(&self, cx: &App) -> bool {
        self.host(cx).about.is_some() && self.is_open(cx)
    }

    pub fn answer(&mut self, is_trusted: bool, cx: &mut Context<Self>) {
        match self.is_asking(cx) {
            false => {}
            true if is_trusted => self.trust(cx),
            true => self.decline(cx),
        }
    }

    fn decline(&mut self, cx: &mut Context<Self>) {
        self.has_declined = true;
        cx.emit(Event::Chosen);
        cx.notify();
    }
}

/// How it looks.
impl Start {
    fn card(&self, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        div()
            .w_full()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
    }

    fn folder_line(&self, folder: &Folder, cx: &Context<Self>) -> Div {
        let name = div()
            .flex_none()
            .font_weight(FontWeight::MEDIUM)
            .child(folder.name().to_owned());
        let path = div()
            .min_w_0()
            .truncate()
            .text_size(cx.small())
            .text_color(cx.quiet())
            .child(self.host(cx).paths.show(folder));
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(cx.space(0.6))
            .child(Icon::Folder.show(cx.space(1.15), cx.quiet()))
            .child(name)
            .child(path)
    }

    fn choice(&self, cx: &mut Context<Self>) -> AnyElement {
        let found = self.found(cx).into_iter().enumerate();
        let rows: Vec<_> = found
            .map(|(index, folder)| {
                let line = self.folder_line(&folder, cx);
                let theme = cx.theme();
                div()
                    .id(("folder", index))
                    .h(cx.space(2.5))
                    .px(cx.space(0.9))
                    .flex()
                    .items_center()
                    .map(|row| match index == self.selected {
                        true => row.bg(theme.list_active),
                        false => row.hover(|row| row.bg(theme.list_hover)),
                    })
                    .child(line)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.look_for(folder.as_str(), cx);
                    }))
            })
            .collect();
        let has_rows = !rows.is_empty();
        let theme = cx.theme();
        self.card(cx)
            .child(
                div()
                    .p(cx.space(0.5))
                    .pr(cx.space(0.7))
                    .flex()
                    .items_center()
                    .gap(cx.space(0.5))
                    .when(has_rows, |search| {
                        search.border_b_1().border_color(theme.border)
                    })
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.search)
                                .appearance(false)
                                .prefix(Icon::Search.show(cx.space(1.1), cx.quiet())),
                        ),
                    )
                    .child(
                        Button::new("browse")
                            .outline()
                            .small()
                            .label("Browse…")
                            .on_click(cx.listener(|this, _, _, cx| this.browse(cx))),
                    ),
            )
            .children(rows)
            .children(self.problem.clone().map(|problem| {
                div()
                    .px(cx.space(0.9))
                    .py(cx.space(0.6))
                    .text_size(cx.small())
                    .text_color(theme.danger)
                    .child(problem)
            }))
            .into_any_element()
    }

    fn chosen(&self, folder: &Folder, cx: &mut Context<Self>) -> AnyElement {
        let line = div()
            .h(cx.space(2.9))
            .px(cx.space(0.9))
            .flex()
            .items_center()
            .gap(cx.space(0.6))
            .child(self.folder_line(folder, cx))
            .child(
                Button::new("change")
                    .ghost()
                    .small()
                    .label("Change")
                    .disabled(self.is_locked)
                    .on_click(cx.listener(|this, _, window, cx| this.change_folder(window, cx))),
            );
        let trust = match self.is_asking(cx) {
            true => Some(self.trust_question(folder, cx).into_any_element()),
            false => None,
        };
        self.card(cx).child(line).children(trust).into_any_element()
    }

    fn trust_question(&self, folder: &Folder, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (name, on) = (folder.name(), self.host(cx).on());
        let text = |text: &'static str| {
            div()
                .text_size(cx.small())
                .line_height(gpui_kit::relative(1.5))
                .text_color(theme.foreground)
                .child(text)
        };
        div()
            .border_t_1()
            .border_color(theme.border)
            .p(cx.space(0.9))
            .flex()
            .flex_col()
            .gap(cx.space(0.6))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Do you trust what's in \"{name}\"{on}?")),
            )
            .child(text(
                "If you do, the agent works in it without asking you. It changes files, runs \
                 commands, and follows the instructions and skills that it finds there. It only \
                 asks before it does something that can't be undone.",
            ))
            .child(text(
                "If you don't, it asks before every change and every command, and doesn't follow \
                 what the folder says.",
            ))
            .children(self.problem.clone().map(|problem| {
                div()
                    .text_size(cx.small())
                    .text_color(theme.danger)
                    .child(problem)
            }))
            .child(
                div()
                    .pt(cx.space(0.2))
                    .flex()
                    .gap(cx.space(0.5))
                    .child(
                        Button::new("trust")
                            .primary()
                            .small()
                            .label("Trust this folder")
                            .tooltip(tip("The agent works without asking", &commands::Allow))
                            .on_click(cx.listener(|this, _, _, cx| this.trust(cx))),
                    )
                    .child(
                        Button::new("ask")
                            .outline()
                            .small()
                            .label("Ask me every time")
                            .tooltip(tip("The agent asks before every change", &commands::Deny))
                            .on_click(cx.listener(|this, _, _, cx| this.decline(cx))),
                    ),
            )
    }
}

impl Render for Start {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.folder {
            None => "Where should the agent work?",
            Some(_) => "New session",
        };
        let body = match self.folder.clone() {
            None => self.choice(cx),
            Some(folder) => self.chosen(&folder, cx),
        };
        div()
            .w_full()
            .key_context(commands::START)
            .on_action(cx.listener(|this, _: &commands::Previous, _, cx| this.select(false, cx)))
            .on_action(cx.listener(|this, _: &commands::Next, _, cx| this.select(true, cx)))
            .flex()
            .flex_col()
            .gap(cx.space(0.9))
            .child(
                div()
                    .text_size(cx.space(1.45))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(body)
    }
}
