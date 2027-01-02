//! How the window looks around the session.

use std::time::Instant;

use gpui_kit::{
    Action as _, AnyElement, App, Context, CursorStyle, Decorations, Div, FontWeight,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement as _, Pixels, Render, SharedString,
    StatefulInteractiveElement as _, StyleRefinement, Styled as _, Window, WindowControlArea,
    base::TestSupportExt as _,
    component::{
        ActiveTheme as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
        scroll::Scrollbar,
    },
    div,
    prelude::FluentBuilder as _,
    px, svg,
};
use jiff::Zoned;
use sepulkit_link::extension::SignIn;

use super::{Drag, Frame};
use crate::{
    key::HostId,
    notice::Notice,
    sessions::{By, Counts},
    view::{
        commands::{self, Quit, tip},
        icon::Icon,
        list,
        look::{FIRST, Look as _},
        notice::Bar,
        pane::WIDEST,
        rest,
    },
};

/// Where the user can take the window. It's as high as in other programs of Windows 11.
pub(super) const STRIP: Pixels = px(40.0);

/// macOS draws its own buttons there, at the left end.
pub(super) const LIGHTS: Pixels = px(72.0);

const CAPTION_BUTTON: Pixels = px(46.0);

impl Frame {
    fn list_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let text = match self.state.list.is_open {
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
        let head = self.handle_of_window(cx);
        let theme = cx.theme();
        let whole = StyleRefinement::default().size_full();
        div()
            .w(px(self.state.list.width))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                head.h(STRIP)
                    .flex_none()
                    .px(cx.space(0.8))
                    .when(cfg!(target_os = "macos"), |head| head.pl(LIGHTS))
                    .flex()
                    .items_center()
                    .gap(cx.space(0.4))
                    .child(Icon::Sepulka.show(cx.space(1.3), theme.primary))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Sepulkit"))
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
            .children(self.importing(cx))
            .child(foot)
    }

    /// With this, the user can move the window and make it as large as the screen. On Windows and
    /// macOS, the system does the work.
    pub(super) fn handle_of_window(&self, cx: &mut Context<Self>) -> Div {
        let handle = div().window_control_area(WindowControlArea::Drag);
        if !cfg!(target_os = "linux") {
            return handle;
        }
        let take = cx.listener(|this, event: &MouseDownEvent, window, _| {
            this.is_taken = event.click_count == 1;
            if event.click_count == 2 {
                window.zoom_window();
            }
        });
        let let_go = cx.listener(|this, _: &MouseUpEvent, _, _| this.is_taken = false);
        let go = cx.listener(|this, event: &MouseMoveEvent, window, _| {
            let is_held = event.pressed_button == Some(MouseButton::Left);
            if std::mem::take(&mut this.is_taken) && is_held {
                window.start_window_move();
            }
        });
        handle
            .on_mouse_down(MouseButton::Left, take)
            .on_mouse_up(MouseButton::Left, let_go)
            .on_mouse_move(go)
    }

    /// Sessions of other programs come in the background, so nobody has to wait for them.
    fn importing(&self, cx: &App) -> Option<Div> {
        let about = self.hosts.read(cx).here().about.as_ref()?;
        let left = about.importing.filter(|left| *left > 0)?;
        let text = match left {
            1 => "Getting one more session from Copilot".to_owned(),
            _ => format!("Getting {left} sessions from Copilot"),
        };
        Some(
            div()
                .flex_none()
                .px(cx.space(1.1))
                .py(cx.space(0.4))
                .text_size(cx.smaller())
                .text_color(cx.quiet())
                .child(text),
        )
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
                let select = Box::new(commands::SelectSessions);
                menu.item(group("By project", By::Project))
                    .item(group("By time", By::Time))
                    .separator()
                    .item(archived)
                    .separator()
                    .menu("Select several", select)
            })
    }

    /// Without the list, something else has to say that another session needs the user.
    fn urgent_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        let current = self.pane().map(|pane| &pane.read(cx).key);
        let entries = self.hosts.read(cx).current_entries();
        let others = entries.filter(|entry| Some(&entry.key) != current);
        // It says the same as the list would.
        let counts = Counts::of(others, &self.list.read(cx).wish, &Zoned::now());
        let label = match (counts.asks, counts.failed + counts.new) {
            (0, 0) => return None,
            (0, news) => format!("{news} new"),
            (1, _) => "1 needs you".to_owned(),
            (asking, _) => format!("{asking} need you"),
        };
        let button = Button::new("urgent").small().tab_stop(false).label(label);
        let button = match counts.asks {
            0 => button.ghost(),
            _ => button.warning(),
        };
        let button = button.tooltip(tip("Go there", &commands::NextUrgent));
        Some(button.on_click(commands::run(commands::NextUrgent)))
    }

    /// Who's signed in, and the way to the settings.
    fn foot(&self, cx: &mut Context<Self>) -> Div {
        let host = self.hosts.read(cx).here();
        let account = host.about.as_ref().and_then(|about| match &about.sign_in {
            SignIn::SignedIn { account, .. } => account.clone(),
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
                    .label("Shortcuts")
                    .tooltip(tip("All commands and shortcuts", &commands::ShowCommands))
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
        let toggle = (!self.state.list.is_open).then(|| {
            let toggle = self.list_button(cx).into_any_element();
            let urgent = self.urgent_button(cx);
            let buttons = div().occlude().flex().items_center().gap(cx.space(0.3));
            buttons.child(toggle).children(urgent)
        });
        let input = self.title_input(cx);
        let title = self.pane().filter(|_| input.is_none()).map(|pane| {
            let pane = pane.read(cx);
            let project = self.hosts.read(cx).entry(&pane.key);
            let project = project.map(|entry| entry.about().to_owned());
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
                        .children(pane.title(cx)),
                )
                .children(project.map(|project| {
                    div()
                        .flex_shrink(FIRST)
                        .min_w_0()
                        .truncate()
                        .text_size(cx.small())
                        .text_color(cx.quiet())
                        .child(project)
                }))
        });
        let chats = self.chats_button(cx);
        let panels = self.panels_button(window, cx);
        let known = self.pane().filter(|pane| !pane.read(cx).is_new());
        let menu = known.map(|pane| {
            let host = pane.read(cx).host(cx);
            let (is_here, can_change) = (host.id.is_here(), host.can_change());
            let menu = Button::new("session-menu")
                .ghost()
                .small()
                .tab_stop(false)
                .icon(Icon::More.in_button())
                .tooltip("What you can do with this session")
                .dropdown_menu(move |menu, _, _| session_menu(menu, is_here, can_change));
            div().occlude().child(menu)
        });
        let device = self.device(cx);
        let has_lights = cfg!(target_os = "macos") && !self.state.list.is_open;
        self.handle_of_window(cx)
            .h(STRIP)
            .flex_none()
            .w_full()
            .flex()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(cx.space(1.1))
                    .when(has_lights, |strip| strip.pl(LIGHTS))
                    .flex()
                    .items_center()
                    .gap(cx.space(0.5))
                    .children(toggle)
                    .children(device)
                    .children(title)
                    .children(input)
                    .children(menu)
                    .children(chats)
                    .child(div().flex_1())
                    .children(panels),
            )
            .when(has_own_buttons(window), |strip| {
                strip.child(caption_buttons(window, cx))
            })
    }

    /// Another device that the session on the screen is on. It's the first thing above the
    /// conversation, so that nobody takes it for one on this computer.
    fn device(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let name = self.pane()?.read(cx).host(cx).place()?;
        let color = cx.theme().primary;
        let device = list::place(name, cx)
            .max_w(cx.space(14.0))
            .h(cx.space(1.7))
            .px(cx.space(0.6))
            .rounded(cx.theme().radius)
            .bg(color.opacity(0.14))
            .text_size(cx.small())
            .font_weight(FontWeight::MEDIUM)
            .text_color(cx.theme().foreground);
        Some(device.id("device").test_support())
    }

    /// The way to what sub-agents did, and back from there.
    fn chats_button(&self, cx: &mut Context<Self>) -> Option<Div> {
        let count = self.count_chats(cx);
        let title = self.chat_title(cx);
        if count == 0 && title.is_none() {
            return None;
        }
        let back = title.is_some().then(|| {
            Button::new("main-chat")
                .outline()
                .xsmall()
                .label("Back to your conversation")
                .tooltip("Back  Esc")
                .on_click(cx.listener(|this, _, window, cx| this.show_main_chat(window, cx)))
        });
        let label: SharedString = match (title, count) {
            (Some(title), _) => title,
            (None, 1) => "1 sub-agent".into(),
            (None, _) => format!("{count} sub-agents").into(),
        };
        let button = Button::new("chats")
            .ghost()
            .xsmall()
            .tab_stop(false)
            .icon(Icon::Chats.in_button())
            .label(label)
            .dropdown_caret(true)
            .tooltip(tip("See what sub-agents did", &commands::ShowChats))
            .on_click(commands::run(commands::ShowChats));
        let buttons = div().occlude().flex().items_center().gap(cx.space(0.4));
        Some(buttons.child(button).children(back))
    }

    /// Between the list and the session.
    fn handle(&self, cx: &mut Context<Self>) -> Div {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(self.state.list.width - 3.0))
            .w(px(6.0))
            .cursor(CursorStyle::ResizeLeftRight)
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.dragging = Some(Drag::List);
                    cx.notify();
                }),
            )
    }

    fn body(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(pane) = self.pane() {
            return self
                .with_panels(pane.clone(), window, cx)
                .into_any_element();
        }
        let is_known = self.hosts.read(cx).here().sessions.is_complete;
        if !is_known {
            return div().into_any_element();
        }
        let choose = div()
            .w_full()
            .flex_1()
            .py(cx.space(1.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(cx.space(1.0))
            .text_color(cx.quiet())
            .child(Icon::Sepulka.show(cx.space(3.0), cx.quiet().opacity(0.6)))
            .child("Choose a session, or start a new one.")
            .child(
                Button::new("start")
                    .primary()
                    .label("New session")
                    .tooltip(tip("New session", &commands::NewSession))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.start(&HostId::here(), None, window, cx);
                    })),
            );
        // What a new user is asked comes a moment later than the rest, which stays where it is.
        let first_run = self.first_run.read(cx).needs_room(cx).then(|| {
            div()
                .w_full()
                .max_w(cx.space(WIDEST))
                .min_h(cx.space(23.5))
                .flex_none()
                .flex()
                .flex_col()
                .justify_end()
                .py(cx.space(1.5))
                .child(self.first_run.clone())
        });
        let page = div()
            .id("empty")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(cx.space(1.5))
            .flex()
            .flex_col()
            .items_center()
            .child(choose)
            .children(first_run);
        let bar = div()
            .absolute()
            .inset_0()
            .left_auto()
            .w(px(12.0))
            .child(Scrollbar::vertical(&self.scroll));
        let page = div().relative().size_full().child(page).child(bar);
        page.into_any_element()
    }
}

fn session_menu(menu: PopupMenu, is_here: bool, can_change: bool) -> PopupMenu {
    let menu = menu.menu("Find…", Box::new(commands::Find)).separator();
    let copy = |menu: PopupMenu| menu.menu("Copy the ID", Box::new(commands::CopyId));
    if !can_change {
        return copy(menu);
    }
    let menu = menu
        .menu("Rename", Box::new(commands::Rename))
        .menu("Mark as new", Box::new(commands::MarkUnread))
        .menu("Archive", Box::new(commands::Archive))
        .separator();
    let menu = match is_here {
        true => menu.menu("Open the folder", Box::new(commands::OpenFolder)),
        false => menu,
    };
    let menu = menu.menu("Work in another folder…", Box::new(commands::MoveSession));
    copy(menu)
        .separator()
        .menu("Delete…", Box::new(commands::Delete))
}

/// On macOS, the system draws them. On Linux, some window managers do, whatever the app asks for.
pub(super) fn has_own_buttons(window: &Window) -> bool {
    let is_own_frame = matches!(window.window_decorations(), Decorations::Client { .. });
    cfg!(windows) || is_own_frame
}

/// As Windows draws them. It also does what they stand for, but Linux doesn't.
pub(super) fn caption_buttons(window: &Window, cx: &App) -> Div {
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
            .when(cfg!(target_os = "linux"), |button| {
                button.on_click(move |_, window, cx| match area {
                    WindowControlArea::Min => window.minimize_window(),
                    WindowControlArea::Close => window.dispatch_action(Quit.boxed_clone(), cx),
                    _ => window.zoom_window(),
                })
            })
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
        // This is asked for every picture, also if only a small part of it is new.
        rest::wake();
        let focused = window.focused(cx);
        cx.defer_in(window, |this, window, cx| {
            this.look_after_focus(focused, window, cx)
        });
        let (here, now) = (self.hosts.read(cx).here(), Instant::now());
        let not_saved = self.not_saved.clone().map(Bar::NotSaved);
        let own = [not_saved, self.safe_notice(cx)].into_iter().flatten();
        let own = own.map(|bar| bar.show(here, cx).into_any_element());
        let shown = self.pane().map(|pane| pane.read(cx).host(cx));
        let shown = shown.filter(|host| !host.id.is_here());
        let hosts = [here].into_iter().chain(shown);
        let notices = hosts.filter_map(|host| {
            let bar = Bar::Host(Notice::of(host, now)?);
            Some(bar.show(host, cx).into_any_element())
        });
        let notices: Vec<AnyElement> = own.chain(notices).collect();
        let side = self.state.list.is_open.then(|| self.side(cx));
        let handle = self.state.list.is_open.then(|| self.handle(cx));
        let strip = self.strip(window, cx);
        let body = self.body(window, cx);
        let viewer = self.viewer(window, cx);
        let theme = cx.theme();
        div()
            .id("sepulkit")
            .key_context(commands::WINDOW)
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(theme.font_size)
            .map(|window| Self::listen(window, cx))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    this.drag_to(event.position.x.into(), window, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_drag(cx)),
            )
            // Lists and the prompt have their own Escape. What's left is a chat of a sub-agent.
            .on_action(cx.listener(|this, _: &commands::Leave, window, cx| {
                this.show_main_chat(window, cx);
            }))
            .children(side)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(strip)
                    .children(notices)
                    .child(div().flex_1().min_h_0().child(body)),
            )
            .children(handle)
            .children(self.picker(cx))
            .children(viewer)
            .children(self.overlay.clone())
            .child(Self::feel_mouse(cx))
    }
}
