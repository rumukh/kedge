//! The window: the list of sessions on the left, and the one that the user works in.

use std::{path::PathBuf, time::Instant};

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, CursorStyle, Div, Entity, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, Render,
    StyleRefinement, Styled as _, Subscription, Window, WindowControlArea,
    component::{
        ActiveTheme as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    },
    div,
    prelude::FluentBuilder as _,
    px, svg,
};

use super::{
    commands::{self, tip},
    hosts::{Changed, Hosts},
    icon::Icon,
    list::{List, Unsent, Wanted},
    look::Look as _,
    notice::{self, Notice},
    pane::{self, Pane},
};
use crate::{
    host::News,
    key::{HostId, SessionKey},
    sessions::By,
    words,
};

/// Where the user can take the window. It's as high as in other programs of Windows 11.
const STRIP: Pixels = px(40.0);
const CAPTION_BUTTON: Pixels = px(46.0);

const NARROWEST_LIST: f32 = 200.0;
const WIDEST_LIST: f32 = 520.0;

/// So many sessions stay as they are, so that going back to them takes no time.
const KEPT: usize = 12;

pub struct Frame {
    hosts: Entity<Hosts>,
    list: Entity<List>,
    /// The sessions that were open lately. The first one is on the screen, unless
    /// [`Self::is_empty`].
    panes: Vec<Entity<Pane>>,
    is_empty: bool,
    is_list_open: bool,
    list_width: f32,
    /// The user is changing the width of the list.
    is_dragging: bool,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Frame {
    pub fn new(hosts: Entity<Hosts>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let list = cx.new(|cx| List::new(hosts.clone(), window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&hosts, window, |this, _, changed: &Changed, window, cx| {
                this.host_changed(changed, window, cx);
            }),
            cx.subscribe_in(&list, window, |this, _, wanted, window, cx| {
                this.carry_out(wanted, window, cx);
            }),
        ];
        let frame = Self {
            hosts,
            list,
            panes: Vec::new(),
            is_empty: true,
            is_list_open: true,
            list_width: 280.0,
            is_dragging: false,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        frame.look_again_later(cx);
        frame
    }

    pub fn hosts(&self) -> &Entity<Hosts> {
        &self.hosts
    }

    pub fn list(&self) -> &Entity<List> {
        &self.list
    }

    /// The session on the screen.
    pub fn pane(&self) -> Option<&Entity<Pane>> {
        self.panes.first().filter(|_| !self.is_empty)
    }

    /// What there's to say about the connection depends on how long it has been like that.
    fn look_again_later(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(notice::PATIENCE).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn host_changed(&mut self, changed: &Changed, _: &mut Window, cx: &mut Context<Self>) {
        match &changed.news {
            News::Connection => {
                self.look_again_later(cx);
                cx.notify();
            }
            News::About => cx.notify(),
            News::List | News::Session(_) => cx.notify(),
            _ => {}
        }
    }

    fn carry_out(&mut self, wanted: &Wanted, window: &mut Window, cx: &mut Context<Self>) {
        match wanted {
            Wanted::Open(key) => self.open(key.clone(), window, cx),
            Wanted::Start(folder) => self.start(folder.clone(), window, cx),
            Wanted::Leave => self.focus_pane(window, cx),
            Wanted::Menu(..) => {}
        }
    }

    fn focus_pane(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.pane() {
            Some(pane) => pane.clone().update(cx, |pane, cx| pane.focus(window, cx)),
            None => window.focus(&self.focus, cx),
        }
    }

    /// Shows a session, and gets it from its host if it isn't there yet.
    pub fn open(&mut self, key: SessionKey, window: &mut Window, cx: &mut Context<Self>) {
        let known = self.panes.iter().position(|pane| pane.read(cx).key == key);
        let pane = match known {
            Some(index) => self.panes.remove(index),
            None => {
                let (hosts, chat) = (self.hosts.clone(), key.chat());
                let key = key.clone();
                let pane = cx.new(|cx| Pane::open(hosts, key, chat, window, cx));
                self.follow(&pane, cx);
                pane
            }
        };
        self.show(pane, window, cx);
    }

    /// Shows the page for a new session. If there's an unsent one without a folder already, it's
    /// that one.
    pub fn start(&mut self, folder: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let is_unused = |pane: &&Entity<Pane>| {
            let pane = pane.read(cx);
            pane.is_new() && pane.is_blank(cx)
        };
        if let Some(unused) = self.panes.iter().find(is_unused).cloned() {
            self.panes.retain(|pane| *pane != unused);
        }
        let key = SessionKey::fresh(&HostId::here());
        let hosts = self.hosts.clone();
        let pane = cx.new(|cx| Pane::start(hosts, key, folder, window, cx));
        self.follow(&pane, cx);
        self.show(pane, window, cx);
    }

    fn follow(&mut self, pane: &Entity<Pane>, cx: &mut Context<Self>) {
        let heard = cx.subscribe(pane, |this, _, _: &pane::Event, cx| {
            this.tell_unsent(cx);
            cx.notify();
        });
        // It ends with the pane.
        heard.detach();
        cx.observe(pane, |_, _, cx| cx.notify()).detach();
    }

    fn show(&mut self, pane: Entity<Pane>, window: &mut Window, cx: &mut Context<Self>) {
        let key = pane.read(cx).key.clone();
        self.panes.insert(0, pane);
        self.is_empty = false;
        self.list
            .update(cx, |list, cx| list.set_current(Some(key), cx));
        self.tell_unsent(cx);
        self.focus_pane(window, cx);
        self.close_old(cx);
        cx.notify();
    }

    /// Lets go of sessions that nobody has looked at for a while.
    fn close_old(&mut self, cx: &mut Context<Self>) {
        while self.panes.len() > KEPT {
            let is_idle = |pane: &Entity<Pane>| pane.read(cx).can_close(cx);
            let Some(index) = self
                .panes
                .iter()
                .rposition(is_idle)
                .filter(|index| *index > 0)
            else {
                return;
            };
            let pane = self.panes.remove(index);
            let (key, chat) = {
                let pane = pane.read(cx);
                (pane.key.clone(), pane.chat.clone())
            };
            let states = self.hosts.update(cx, |hosts, _| {
                let host = hosts.get_mut(&key.host);
                [host.close(&chat), host.close(&key.session)]
            });
            cx.background_spawn(async move { drop(states) }).detach();
        }
    }

    fn tell_unsent(&self, cx: &mut Context<Self>) {
        let unsent = self.panes.iter().filter_map(|pane| {
            let pane = pane.read(cx);
            let is_shown = pane.is_new() && !pane.is_blank(cx);
            is_shown.then(|| Unsent {
                key: pane.key.clone(),
                title: pane.title(cx),
                project: pane
                    .folder(cx)
                    .map_or("".into(), |it| words::folder(&it).into()),
            })
        });
        let mut unsent: Vec<Unsent> = unsent.collect();
        // The order of the panes changes with every click, but the list should be still.
        unsent.sort_by(|a, b| b.key.cmp(&a.key));
        self.list.update(cx, |list, cx| list.set_unsent(unsent, cx));
    }

    pub fn toggle_list(&mut self, cx: &mut Context<Self>) {
        self.is_list_open = !self.is_list_open;
        cx.notify();
    }
}

/// How it looks.
impl Frame {
    fn list_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let text = match self.is_list_open {
            true => "Hide the list",
            false => "Show the list",
        };
        Button::new("toggle-list")
            .ghost()
            .small()
            .tab_stop(false)
            .icon(Icon::Sidebar.in_button())
            .tooltip(tip(text, &commands::ToggleList))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_list(cx)))
    }

    fn side(&self, cx: &mut Context<Self>) -> Div {
        let toggle = self.list_button(cx).into_any_element();
        let menu = self.list_menu(cx).into_any_element();
        let foot = self.foot(cx);
        let theme = cx.theme();
        let whole = StyleRefinement::default().size_full();
        div()
            .w(px(self.list_width))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                div()
                    .h(STRIP)
                    .flex_none()
                    .px(cx.space(0.8))
                    .flex()
                    .items_center()
                    .gap(cx.space(0.4))
                    .window_control_area(WindowControlArea::Drag)
                    .child(Icon::Anchor.show(cx.space(1.3), theme.primary))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Kedge"))
                    .child(div().flex_1())
                    .child(div().occlude().child(menu))
                    .child(div().occlude().child(toggle)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(self.list.clone().cached(whole)),
            )
            .child(foot)
    }

    fn list_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let list = self.list.downgrade();
        let (by, shows_archived) = {
            let wish = &self.list.read(cx).wish;
            (wish.by, wish.shows_archived)
        };
        Button::new("list-menu")
            .ghost()
            .small()
            .tab_stop(false)
            .icon(Icon::Settings.in_button())
            .tooltip("What the list shows")
            .dropdown_menu(move |menu, _, _| {
                let group = |label: &'static str, wanted: By| {
                    let list = list.clone();
                    PopupMenuItem::new(label)
                        .checked(by == wanted)
                        .on_click(move |_, _, cx| {
                            let _ = list.update(cx, |list, cx| list.group_by(wanted, cx));
                        })
                };
                let archived = {
                    let list = list.clone();
                    PopupMenuItem::new("Archived sessions")
                        .checked(shows_archived)
                        .on_click(move |_, _, cx| {
                            let _ =
                                list.update(cx, |list, cx| list.show_archived(!shows_archived, cx));
                        })
                };
                menu.item(group("By project", By::Project))
                    .item(group("By time", By::Time))
                    .separator()
                    .item(archived)
            })
    }

    /// Who's signed in, and the way to the settings.
    fn foot(&self, cx: &mut Context<Self>) -> Div {
        let host = self.hosts.read(cx).here();
        let account = host.about.as_ref().and_then(|about| match &about.sign_in {
            kedge_link::extension::SignIn::SignedIn { account, .. } => account.clone(),
            _ => None,
        });
        let theme = cx.theme();
        div()
            .flex_none()
            .h(cx.space(2.9))
            .px(cx.space(0.8))
            .flex()
            .items_center()
            .gap(cx.space(0.5))
            .border_t_1()
            .border_color(theme.sidebar_border)
            .text_size(cx.small())
            .text_color(cx.quiet())
            .child(Icon::Person.show(cx.space(1.1), cx.quiet()))
            .child(div().flex_1().min_w_0().truncate().children(account))
            .child(
                Button::new("all-commands")
                    .ghost()
                    .xsmall()
                    .tab_stop(false)
                    .label("Keys")
                    .tooltip(tip("All commands and keys", &commands::ShowCommands))
                    .on_click(commands::run(commands::ShowCommands)),
            )
            .child(
                Button::new("settings")
                    .ghost()
                    .xsmall()
                    .tab_stop(false)
                    .label("Settings")
                    .tooltip(tip("Settings", &commands::OpenSettings))
                    .on_click(commands::run(commands::OpenSettings)),
            )
    }

    /// The top of the window: what the session is called, and what can be done with it.
    fn strip(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let toggle = (!self.is_list_open).then(|| {
            let toggle = self.list_button(cx).into_any_element();
            div().occlude().child(toggle)
        });
        let title = self.pane().map(|pane| {
            let pane = pane.read(cx);
            let project = self.hosts.read(cx).entry(&pane.key);
            let project = project.map(|entry| entry.project.name.clone());
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(cx.space(0.6))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(pane.title(cx)),
                )
                .children(project.map(|project| {
                    div()
                        .flex_none()
                        .text_size(cx.small())
                        .text_color(cx.quiet())
                        .child(project)
                }))
        });
        let menu = self.pane().filter(|pane| !pane.read(cx).is_new()).map(|_| {
            let menu = Button::new("session-menu")
                .ghost()
                .small()
                .tab_stop(false)
                .icon(Icon::More.in_button())
                .tooltip("What you can do with this session")
                .dropdown_menu(session_menu);
            div().occlude().child(menu)
        });
        div()
            .h(STRIP)
            .flex_none()
            .w_full()
            .flex()
            .items_center()
            .window_control_area(WindowControlArea::Drag)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(cx.space(1.1))
                    .flex()
                    .items_center()
                    .gap(cx.space(0.5))
                    .children(toggle)
                    .children(title)
                    .children(menu),
            )
            .child(caption_buttons(window, cx))
    }

    /// Between the list and the session.
    fn handle(&self, cx: &mut Context<Self>) -> Div {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(self.list_width - 3.0))
            .w(px(6.0))
            .cursor(CursorStyle::ResizeLeftRight)
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.is_dragging = true;
                    cx.notify();
                }),
            )
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(pane) = self.pane() {
            return pane.clone().into_any_element();
        }
        let is_known = self.hosts.read(cx).here().sessions.is_complete;
        if !is_known {
            return div().into_any_element();
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(cx.space(1.0))
            .text_color(cx.quiet())
            .child(Icon::Anchor.show(cx.space(3.0), cx.quiet().opacity(0.6)))
            .child("Choose a session, or start a new one.")
            .child(
                Button::new("start")
                    .primary()
                    .label("New session")
                    .tooltip(tip("New session", &commands::NewSession))
                    .on_click(cx.listener(|this, _, window, cx| this.start(None, window, cx))),
            )
            .into_any_element()
    }
}

fn session_menu(menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>) -> PopupMenu {
    menu.menu("Rename", Box::new(commands::Rename))
        .menu("Mark as new", Box::new(commands::MarkUnread))
        .menu("Archive", Box::new(commands::Archive))
        .separator()
        .menu("Open the folder", Box::new(commands::OpenFolder))
        .menu("Copy the ID", Box::new(commands::CopyId))
        .separator()
        .menu("Delete…", Box::new(commands::Delete))
}

/// As Windows draws them. It also does what they stand for.
fn caption_buttons(window: &Window, cx: &App) -> Div {
    let theme = cx.theme();
    let color = match window.is_window_active() {
        true => theme.foreground,
        false => theme.muted_foreground,
    };
    let button = |id: &'static str, lines: &'static str, area: WindowControlArea| {
        let is_close = area == WindowControlArea::Close;
        div()
            .id(id)
            .group(id)
            .w(CAPTION_BUTTON)
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .window_control_area(area)
            .hover(|button| match is_close {
                true => button.bg(gpui_kit::rgb(0x00c4_2b1c)),
                false => button.bg(theme.list_hover),
            })
            .child(
                svg()
                    .data(lines.as_bytes())
                    .size(px(10.0))
                    .text_color(color)
                    .when(is_close, |icon| {
                        icon.group_hover(id, |icon| icon.text_color(gpui_kit::white()))
                    }),
            )
    };
    let middle = match window.is_maximized() {
        true => RESTORE,
        false => MAXIMIZE,
    };
    div()
        .h_full()
        .flex_none()
        .flex()
        .child(button("minimize", MINIMIZE, WindowControlArea::Min))
        .child(button("maximize", middle, WindowControlArea::Max))
        .child(button("close", CLOSE, WindowControlArea::Close))
}

const MINIMIZE: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10' fill='none' \
                        stroke='black'><path d='M0 5.5h10'/></svg>";
const MAXIMIZE: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10' fill='none' \
                        stroke='black'><rect x='.5' y='.5' width='9' height='9' rx='1'/></svg>";
const RESTORE: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10' fill='none' \
                       stroke='black'><rect x='.5' y='2.5' width='7' height='7' rx='1'/>\
                       <path d='M2.5 2.5v-1c0-.6.4-1 1-1h5c.6 0 1 .4 1 1v5c0 .6-.4 1-1 1h-1'/></svg>";
const CLOSE: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10' fill='none' \
                     stroke='black'><path d='M.4 .4l9.2 9.2M9.6 .4L.4 9.6'/></svg>";

impl Render for Frame {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let host = self.hosts.read(cx).here();
        let notice = Notice::of(host, Instant::now()).map(|notice| notice.show(host, cx));
        let side = self.is_list_open.then(|| self.side(cx));
        let handle = self.is_list_open.then(|| self.handle(cx));
        let strip = self.strip(window, cx);
        let body = self.body(cx);
        let theme = cx.theme();
        div()
            .id("kedge")
            .key_context(commands::WINDOW)
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(theme.font_size)
            .on_action(cx.listener(|this, _: &commands::NewSession, window, cx| {
                this.start(None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::ToggleList, _, cx| this.toggle_list(cx)))
            .on_action(cx.listener(|this, _: &commands::FindSession, window, cx| {
                this.is_list_open = true;
                this.list
                    .update(cx, |list, cx| list.focus_search(window, cx));
                cx.notify();
            }))
            .on_mouse_move(
                cx.listener(|this, event: &gpui_kit::MouseMoveEvent, _, cx| {
                    if this.is_dragging && event.pressed_button == Some(MouseButton::Left) {
                        let width = f32::from(event.position.x);
                        this.list_width = width.clamp(NARROWEST_LIST, WIDEST_LIST);
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if std::mem::take(&mut this.is_dragging) {
                        cx.notify();
                    }
                }),
            )
            .children(side)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(strip)
                    .children(notice)
                    .child(div().flex_1().min_h_0().child(body)),
            )
            .children(handle)
    }
}
