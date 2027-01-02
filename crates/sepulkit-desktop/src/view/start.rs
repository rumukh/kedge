//! The page for a new session: first the device and the folder, then whether the user trusts what's
//! in there. The prompt is below, in the same place as in every other session.

use std::{path::PathBuf, time::Instant};

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, Entity, EventEmitter, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        scroll::Scrollbar,
    },
    div, px, relative,
};

use super::{
    commands::{self, tip},
    first_run::FirstRun,
    folder_picker::{self, FolderPicker, Picked},
    hosts::{Changed, Hosts},
    icon::Icon,
    list::place as device,
    look::{FIRST, Look as _},
    pane::WIDEST,
};
use crate::{
    folder::{Folder, Workplace},
    host::{Host, News},
    key::HostId,
    store,
};

pub enum Event {
    /// The user has said where. Now comes the prompt.
    Chosen,
    /// Something else that should survive the end of the app.
    Changed,
    /// The agent should work on another device.
    Moved(HostId),
}

/// What the user does on the page now.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Folder {
        /// They come later than the field above them.
        has_rows: bool,
    },
    Trust,
    Prompt,
}

pub struct Start {
    hosts: Entity<Hosts>,
    host: HostId,
    place: Option<Workplace>,
    picker: Entity<FolderPicker>,
    /// The user doesn't want to trust the folder, at least not now.
    has_declined: bool,
    /// The user trusts it, but the host doesn't know that yet.
    has_trusted: bool,
    /// The first prompt is already on its way to this folder.
    is_locked: bool,
    /// Why the host doesn't trust it.
    problem: Option<SharedString>,
    first_run: Entity<FirstRun>,
    scroll: ScrollHandle,
    /// The step that's on the screen.
    step: Option<Step>,
    _subscriptions: [Subscription; 2],
}

/// What it means whether a folder is trusted.
struct Words {
    if_so: &'static str,
    if_not: &'static str,
    about_yes: &'static str,
    no: &'static str,
    about_no: &'static str,
}

const WITH_QUESTIONS: Words = Words {
    if_so: "If you do, the agent works in it without asking you. It changes files, runs commands, and \
            follows the instructions and skills that it finds there. It only asks before it does \
            something that can't be undone.",
    if_not: "If you don't, it asks before every change and every command, and doesn't follow what the \
             folder says.",
    about_yes: "The agent works without asking",
    no: "Ask me every time",
    about_no: "The agent asks before every change",
};

/// If the user allows all in all sessions.
const WITHOUT_QUESTIONS: Words = Words {
    if_so: "If you do, the agent follows the instructions and skills that it finds there.",
    if_not: "If you don't, it doesn't follow what the folder says. It never asks you before it does \
             something, because you allow all in all sessions.",
    about_yes: "The agent follows what the folder says",
    no: "Don't trust it",
    about_no: "The agent doesn't follow what the folder says",
};

const ABOUT_CHATS: &str = "The agent can do the same as anywhere else, but it knows nothing of your projects. What it \
                           makes is in a folder of its own, and goes together with the chat when you delete it.";

/// Why there can't be a chat without a folder on this device, or not yet.
pub fn chat_obstacle(host: &Host) -> Option<String> {
    let place = host.place().unwrap_or("the host");
    match host.has_chats() {
        Some(true) => None,
        Some(false) => Some(format!(
            "Sepulkit{} is too old for a chat without a folder. Update it first, or choose a folder.",
            host.on()
        )),
        None => Some(format!(
            "Wait until {place} is there. It knows whether it can do that without a folder."
        )),
    }
}

impl EventEmitter<Event> for Start {}

impl Start {
    pub fn new(
        hosts: Entity<Hosts>,
        host: HostId,
        place: Option<Workplace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let picker = cx.new(|cx| FolderPicker::new(hosts.clone(), host.clone(), window, cx));
        picker.update(cx, |picker, cx| picker.offer_chat(cx));
        let subscriptions = [
            cx.subscribe(&hosts, |this, _, changed: &Changed, cx| {
                match changed.news {
                    News::About if changed.host == this.host => this.leave_it_to_the_host(cx),
                    // Which devices there are, and which of them are there.
                    News::Device | News::Connection => {}
                    // Whether it's the first one.
                    News::List if changed.host == this.host => {}
                    _ => return,
                }
                cx.notify();
            }),
            cx.subscribe(&picker, |this, _, Picked(place), cx| {
                this.choose(place.clone(), cx);
            }),
        ];
        let first_run = cx.new(|cx| FirstRun::new(hosts.clone(), host.clone(), cx));
        Self {
            hosts,
            host,
            place,
            picker,
            has_declined: false,
            has_trusted: false,
            is_locked: false,
            problem: None,
            first_run,
            scroll: ScrollHandle::new(),
            step: None,
            _subscriptions: subscriptions,
        }
    }

    /// `None` if the user hasn't chosen anything yet.
    pub fn place(&self) -> Option<&Workplace> {
        self.place.as_ref()
    }

    /// The user doesn't want any folder.
    pub fn choose_chat(&mut self, cx: &mut Context<Self>) {
        self.choose(Workplace::Chat, cx);
    }

    fn choose(&mut self, place: Workplace, cx: &mut Context<Self>) {
        self.place = Some(place);
        self.has_declined = false;
        self.has_trusted = false;
        cx.emit(Event::Chosen);
        cx.notify();
    }

    /// `None` if the user hasn't chosen anything yet, or doesn't want any.
    pub fn folder(&self) -> Option<&Folder> {
        match self.place.as_ref()? {
            Workplace::Folder(folder) => Some(folder),
            Workplace::Chat => None,
        }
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

    /// From now on, it's about the folders of this one.
    pub fn set_host(&mut self, host: HostId, window: &mut Window, cx: &mut Context<Self>) {
        self.host = host.clone();
        self.first_run = cx.new(|cx| FirstRun::new(self.hosts.clone(), host.clone(), cx));
        self.picker
            .update(cx, |picker, cx| picker.set_host(host, window, cx));
        self.change_folder(window, cx);
    }

    fn host<'a>(&self, cx: &'a App) -> &'a Host {
        self.hosts.read(cx).get(&self.host)
    }

    /// Once the host knows that the folder is trusted, only the host counts. Otherwise, this would
    /// give trust again that the user has taken back somewhere else.
    fn leave_it_to_the_host(&mut self, cx: &mut Context<Self>) {
        let folder = self.folder().filter(|_| self.has_trusted);
        if folder.is_some_and(|folder| self.host(cx).trusts(folder)) {
            self.has_trusted = false;
            cx.emit(Event::Changed);
        }
    }

    /// Whether nobody has said yet if the folder is trusted.
    fn is_open(&self, cx: &App) -> bool {
        let folder = self.folder();
        let has_answer = self.has_trusted || self.has_declined;
        folder.is_some_and(|folder| !has_answer && !self.host(cx).trusts(folder))
    }

    /// Why nothing can be sent yet.
    pub fn obstacle(&self, cx: &App) -> Option<String> {
        let host = self.host(cx);
        if let Some(watched) = host.only_watched() {
            return Some(watched);
        }
        let folder = match &self.place {
            None => {
                let text =
                    "Choose the folder first in which the agent should work, or \"No folder\".";
                return Some(text.into());
            }
            Some(Workplace::Chat) => return chat_obstacle(host),
            Some(Workplace::Folder(folder)) => folder,
        };
        self.is_open(cx).then(|| match self.is_asking(cx) {
            true => {
                let (name, on) = (folder.name(), host.on());
                format!(
                    "Say first whether you trust the folder \"{name}\"{on}: Alt+Y for yes, Alt+N for no."
                )
            }
            false => {
                let place = host.place().unwrap_or("the host");
                format!("Wait until {place} is there. It knows whether you trust this folder.")
            }
        })
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker
            .update(cx, |picker, cx| picker.focus(window, cx));
    }

    /// The user has written the prompt first and wants to send it. They go on here, also if they've
    /// scrolled away.
    pub fn show_what_is_missing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.place.is_none() {
            self.focus(window, cx);
        }
        self.step = None;
        cx.notify();
    }

    /// One that the user has found on this computer.
    pub fn take(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.picker.update(cx, |picker, cx| picker.take(folder, cx));
    }

    fn change_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.place = None;
        self.has_declined = false;
        self.has_trusted = false;
        self.problem = None;
        self.focus(window, cx);
        cx.emit(Event::Changed);
        cx.notify();
    }

    /// Counts at once. The first prompt makes sure that the host knows it before the agent starts.
    fn trust(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.folder().cloned() else {
            return;
        };
        self.has_trusted = true;
        self.problem = None;
        let link = self.host(cx).link.clone();
        let done = cx.background_spawn(async move { link.trust_before_prompt(&folder).await });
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
    /// Whoever has only one device doesn't have to say which one.
    fn devices(&self, cx: &mut Context<Self>) -> Option<Div> {
        let now = Instant::now();
        let hosts = self.hosts.read(cx).places();
        let hosts: Vec<_> = hosts
            .map(|host| {
                (
                    host.id.clone(),
                    host.place().map(str::to_owned),
                    host.is_there(now),
                )
            })
            .collect();
        if hosts.len() < 2 {
            return None;
        }
        let keys = commands::keys(&commands::NewSessionThere);
        let buttons = hosts.into_iter().enumerate();
        let buttons = buttons.map(|(index, (id, name, is_there))| {
            let name = name.unwrap_or_else(|| "This computer".into());
            let soon = if is_there {
                ""
            } else {
                " as soon as it's there"
            };
            let tooltip = format!("Work on {name}{soon}. {keys} goes to the next device.");
            Button::new(("device", index))
                .small()
                .outline()
                .icon(Icon::Device.in_button())
                .label(name)
                .selected(id == self.host)
                .tooltip(tooltip)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if id != this.host {
                        cx.emit(Event::Moved(id.clone()));
                    }
                }))
        });
        let buttons = buttons.collect::<Vec<_>>();
        let more = Button::new("devices")
            .small()
            .ghost()
            .icon(Icon::New.in_button())
            .tooltip(tip("Other devices", &commands::ShowDevices))
            .on_click(commands::run(commands::ShowDevices));
        let row = div().flex().flex_wrap().gap(cx.space(0.4));
        Some(row.children(buttons).child(more))
    }

    fn chosen(&self, place: &Workplace, cx: &mut Context<Self>) -> AnyElement {
        let host = self.host(cx);
        let about = match place {
            Workplace::Folder(folder) => {
                let path = host.paths.show(folder);
                folder_picker::line(folder.name(), Some(path), cx)
            }
            Workplace::Chat => folder_picker::line_with(Icon::Chats, "No folder", None, cx),
        };
        let device = host.place().map(|name| device(name, cx));
        let device = device.map(|device| device.max_w(cx.space(12.0)).text_size(cx.small()));
        let theme = cx.theme();
        let line = div()
            .h(cx.space(2.9))
            .px(cx.space(0.9))
            .flex()
            .items_center()
            .gap(cx.space(0.6))
            .child(about)
            .children(device)
            .child(
                Button::new("change")
                    .ghost()
                    .small()
                    .label("Change")
                    .disabled(self.is_locked)
                    .on_click(cx.listener(|this, _, window, cx| this.change_folder(window, cx))),
            );
        let card = div()
            .w_full()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
            .child(line);
        let folder = self.folder().filter(|_| self.is_asking(cx));
        let trust = folder.map(|folder| self.trust_question(folder, cx).into_any_element());
        let card = card.children(trust);
        // What nobody would expect of a folder that they don't see.
        let note = (*place == Workplace::Chat).then(|| {
            div()
                .pt(cx.space(0.7))
                .px(cx.space(0.9))
                .text_size(cx.small())
                .line_height(relative(1.5))
                .text_color(cx.quiet())
                .child(ABOUT_CHATS)
        });
        div().child(card).children(note).into_any_element()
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
        let trust = match on.is_empty() {
            true => "Trust this folder".into(),
            false => format!("Trust it{on}"),
        };
        let words = match self.host(cx).allows_all() {
            true => &WITHOUT_QUESTIONS,
            false => &WITH_QUESTIONS,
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
            .child(text(words.if_so))
            .child(text(words.if_not))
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
                    .flex_wrap()
                    .gap(cx.space(0.5))
                    .child(
                        Button::new("trust")
                            .primary()
                            .small()
                            .label(trust)
                            .tooltip(tip(words.about_yes, &commands::Allow))
                            .on_click(cx.listener(|this, _, _, cx| this.trust(cx))),
                    )
                    .child(
                        Button::new("ask")
                            .outline()
                            .small()
                            .label(words.no)
                            .tooltip(tip(words.about_no, &commands::Deny))
                            .on_click(cx.listener(|this, _, _, cx| this.decline(cx))),
                    ),
            )
    }
}

impl Render for Start {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.place {
            None => "Where should the agent work?",
            Some(Workplace::Folder(_)) => "New session",
            Some(Workplace::Chat) => "New chat",
        };
        let title = div()
            .pb(cx.space(0.9))
            .text_size(cx.space(1.45))
            .font_weight(FontWeight::SEMIBOLD)
            .child(title);
        let devices = self.devices(cx).filter(|_| self.place.is_none());
        let devices = devices.map(|devices| devices.pb(cx.space(0.9)));
        let (step, body) = match self.place.clone() {
            None => {
                let has_rows = self.picker.read(cx).has_rows();
                let picker = self.picker.clone().into_any_element();
                (Step::Folder { has_rows }, picker)
            }
            Some(place) => {
                let step = match self.is_asking(cx) {
                    true => Step::Trust,
                    false => Step::Prompt,
                };
                (step, self.chosen(&place, cx))
            }
        };
        let sessions = &self.host(cx).sessions;
        let is_first = sessions.is_complete && !sessions.has_own();
        // It gets longer and shorter while the user types, so it isn't in the middle.
        let above = div().h(relative(0.14));
        let above = match is_first {
            // What a new user is asked comes a moment later than the rest, which stays where it is.
            true => above.flex_none(),
            false => above.flex_shrink(FIRST),
        };
        let parts = [Some(title), devices, Some(div().child(body))];
        let parts = parts.into_iter().flatten().map(|part| part.flex_none());
        let mut parts: Vec<_> = [above].into_iter().chain(parts).collect();
        if self.step.replace(step) != Some(step) {
            // In a low window, only a part of it is on the screen.
            match step {
                Step::Folder { .. } | Step::Prompt => self.scroll.scroll_to_item(parts.len() - 1),
                // The buttons are at the end.
                Step::Trust => self.scroll.scroll_to_bottom(),
            }
        }
        // One question at a time is enough.
        if is_first && step != Step::Trust {
            let first_run = div().pt(cx.space(1.5)).child(self.first_run.clone());
            parts.extend([div().flex_1(), first_run.flex_none()]);
        }
        let parts = parts.into_iter();
        let parts = parts.map(|part| part.w_full().max_w(cx.space(WIDEST)));
        let page = div()
            .id("start")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .items_center()
            .px(cx.space(1.5))
            .pb(cx.space(1.0))
            .children(parts);
        let bar = div()
            .absolute()
            .inset_0()
            .left_auto()
            .w(px(12.0))
            .child(Scrollbar::vertical(&self.scroll));
        div().relative().size_full().child(page).child(bar)
    }
}
