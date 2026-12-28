//! What extensions add to the window. Everything about them is in `kedge-panels`, and this is only
//! where it meets the rest of the window.

use std::{
    path::Path,
    time::{Duration, Instant},
};

use gpui_kit::{
    App, AppContext as _, Context, CursorStyle, Div, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, SharedString, Styled as _, Task, Window,
    component::{
        ActiveTheme as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        notification::Notification,
    },
    div, px,
};
use kedge_core::id::PromptId;
use kedge_panels::{
    Area, Extensions, Held, News, PanelName,
    area::{self, Event},
    commands::{Order, WhenOver},
    door::Door,
    keys::{self, Keyed, Pressed},
    manage,
};
use kedge_transcript::{link::Target, view::icon::Icon};

use super::{Drag, Frame, WIDEST_LIST};
use crate::{
    settings::Settings,
    store::{Loaded, Store},
    view::{
        change_settings,
        commands::{self, WINDOW, tip},
        files,
        hosts::{Extended, Hosts},
        notice::Notice,
        pane::Pane,
    },
};

const NARROWEST: f32 = 240.0;

/// The session needs at least so much. In a window that doesn't have it, there are no panels.
const LEAST_FOR_SESSION: f32 = 380.0;

/// Between the session and the panels.
const HANDLE: f32 = 6.0;

/// After so many crashes soon after the start, the window shows nothing of extensions.
const MOST_CRASHES: usize = 2;

/// Once the app has been there for so long, a crash has nothing to do with its start.
const PROBATION: Duration = Duration::from_secs(60);

/// If the app has crashed each time lately, an extension may be the reason. Then nothing of them
/// counts from the start on, not even their colours.
pub fn be_careful(loaded: &mut Loaded, store: &Store) {
    let crashes = loaded.crashes;
    if crashes >= MOST_CRASHES && !loaded.settings.safe_mode {
        tracing::warn!("the app has crashed {crashes} times, so it leaves out extensions");
        loaded.settings.safe_mode = true;
        store.save_settings(&loaded.settings);
    }
}

/// Everything that the frame has for extensions.
pub struct Extending {
    known: Entity<Extensions>,
    area: Entity<Area>,
    has_crashed: bool,
    /// Whoever holds a key wants what it does only once.
    key: Held<Pressed>,
    /// Removes the note about new colours after a while.
    pub(super) colours: Task<()>,
}

impl Extending {
    pub fn new(hosts: &Entity<Hosts>, window: &mut Window, cx: &mut Context<Frame>) -> Self {
        area::init(cx);
        let door = Door::new(hosts.read(cx).here().link.clone());
        let is_safe = cx.global::<Settings>().safe_mode;
        let known = cx.new(|cx| Extensions::new(door, is_safe, cx));
        let area = cx.new(|cx| Area::new(known.clone(), window, cx));
        cx.subscribe_in(hosts, window, |this, _, extended, window, cx| {
            this.take_extended(extended, window, cx);
        })
        .detach();
        cx.observe(&known, |this, known, cx| {
            keys::bind(&known, WINDOW, cx);
            let is_safe = known.read(cx).is_safe();
            change_settings(cx, |settings| settings.safe_mode = is_safe);
            this.follow_themes(cx);
            cx.notify();
        })
        .detach();
        cx.subscribe_in(&known, window, |this, _, news, window, cx| {
            this.heard_of_extensions(news, window, cx);
        })
        .detach();
        cx.subscribe_in(&area, window, |this, _, event, window, cx| {
            this.area_wants(event, window, cx);
        })
        .detach();
        cx.observe(&area, |this, _, _| this.paint_soon()).detach();
        Self {
            known,
            area,
            has_crashed: false,
            key: Held::default(),
            colours: Task::ready(()),
        }
    }
}

impl Frame {
    /// Where the panels are.
    pub fn area(&self) -> &Entity<Area> {
        &self.extending.area
    }

    /// The same panels as before. The window that was there until now may just have changed whether
    /// there are any.
    pub(super) fn restore_panels(&mut self, cx: &mut Context<Self>) {
        let is_safe = cx.global::<Settings>().safe_mode;
        let known = &self.extending.known;
        known.update(cx, |known, cx| known.set_safe(is_safe, cx));
        let tabs = self.state.panels.tabs.clone();
        self.area().update(cx, |area, cx| area.restore(tabs, cx));
    }

    /// The app has just been started, and nobody knows yet whether that goes well.
    pub(super) fn begin_probation(&mut self, crashes: usize, cx: &mut Context<Self>) {
        self.extending.has_crashed = crashes >= MOST_CRASHES;
        let Some(store) = cx.try_global::<Store>().cloned() else {
            return;
        };
        let ends = store.clone();
        // Not of this frame: it's gone by then.
        let app: &App = cx;
        app.on_app_quit(move |_| {
            ends.started_well();
            async {}
        })
        .detach();
        let probation = cx.background_executor().timer(PROBATION);
        cx.background_spawn(async move {
            probation.await;
            store.started_well();
        })
        .detach();
    }

    pub(super) fn safe_notice(&self, cx: &App) -> Option<Notice> {
        let extensions = &self.extending.known;
        extensions.read(cx).is_safe().then(|| Notice::Safe {
            extensions: extensions.clone(),
            has_crashed: self.extending.has_crashed,
        })
    }

    pub(super) fn known_extensions(&self) -> &Entity<Extensions> {
        &self.extending.known
    }

    pub(super) fn extend(&self, pane: &Entity<Pane>, cx: &mut Context<Self>) {
        let known = self.extending.known.clone();
        pane.update(cx, |pane, cx| pane.extend(known, cx));
    }

    /// Runs a command of an extension. Its session is there. If it comes from a prompt, the pane
    /// keeps that until the command is over.
    pub(super) fn run(
        &mut self,
        order: Order,
        pane: &Entity<Pane>,
        prompt: Option<PromptId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.paint_soon();
        let door = self.extending.known.read(cx).door.clone();
        let when_over = prompt.map(|prompt| {
            // The pane stays as long as this does, also if the user goes somewhere else.
            let pane = pane.clone();
            let tell = move |end, cx: &mut App| {
                pane.update(cx, |pane, cx| pane.command_ended(prompt, end, cx));
            };
            Box::new(tell) as WhenOver
        });
        kedge_panels::commands::run(&door, order, when_over, window, cx);
    }

    /// Somebody has pressed a key of an extension.
    pub(super) fn pressed(
        &mut self,
        pressed: &Pressed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &mut self.extending.key;
        let is_pressed = key.is_pressed(pressed.clone(), Instant::now());
        let known = self.extending.known.read(cx);
        match keys::find(known, pressed, cx) {
            Some(_) if !is_pressed => {}
            Some(Keyed::Command(extension, command)) => {
                let (extension, command) = (extension.to_owned(), command.to_owned());
                self.run_command(&extension, &command, window, cx);
            }
            Some(Keyed::Panel(extension, panel)) => {
                let (extension, panel) = (extension.to_owned(), panel.to_owned());
                self.toggle_panel(PanelName { extension, panel }, window, cx);
            }
            // The extension isn't there any more, so it's a key like any other.
            None => cx.propagate(),
        }
    }

    pub(super) fn released(&mut self) {
        self.extending.key.release();
    }

    /// For the session on the screen.
    pub(super) fn run_command(
        &mut self,
        extension: &str,
        command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.pane().cloned() {
            Some(pane) => pane.update(cx, |pane, cx| pane.run(extension, command, cx)),
            None => {
                let why = "Open a session first, because this works in one.";
                let note = Notification::new().message(why);
                window.push_notification(note, cx);
            }
        }
    }

    fn take_extended(&mut self, extended: &Extended, window: &mut Window, cx: &mut Context<Self>) {
        if extended.host != self.hosts.read(cx).here().id {
            return;
        }
        self.paint_soon();
        let Extending { known, area, .. } = &self.extending;
        known.update(cx, |known, cx| known.take(&extended.update, cx));
        area.update(cx, |area, cx| area.take(&extended.update, window, cx));
    }

    fn area_wants(&mut self, event: &Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Open(target) => self.follow_link(target.clone(), window, cx),
            Event::Changed => self.save_soon(cx),
            Event::Show => {
                self.state.panels.is_open = true;
                self.save_soon(cx);
                cx.notify();
            }
            Event::Leave => self.focus_pane(window, cx),
            Event::About(name) => self.show_extensions(name.as_deref(), window, cx),
        }
    }

    fn follow_link(&self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.pane().map(|pane| pane.read(cx));
        let folder = pane.and_then(|pane| {
            let folder = pane.folder(cx)?;
            folder.here(&pane.key.host).map(Path::to_owned)
        });
        let window = window.window_handle();
        let missing = move |path: &Path, cx: &mut App| {
            let problem = format!("{} isn't there.", path.display());
            let _ = window.update(cx, |_, window, cx| {
                window.push_notification(Notification::error(problem), cx);
            });
        };
        files::open(target, folder.as_deref(), missing, cx);
    }

    /// The session on the screen, if the host knows it already. Panels of sessions on other devices
    /// would come from the extensions there.
    pub(super) fn tell_session(&self, cx: &mut Context<Self>) {
        let pane = self.pane().map(|pane| pane.read(cx));
        let is_elsewhere = pane.is_some_and(|pane| !pane.key.host.is_here());
        let session = pane.filter(|pane| !pane.is_new() && !is_elsewhere);
        let session = session.map(|pane| pane.key.id().to_owned());
        self.extending.area.update(cx, |area, cx| {
            area.set_session(session.as_deref(), is_elsewhere, cx);
        });
    }

    /// The page with all of them. With a name, it's about this one.
    pub(super) fn show_extensions(
        &self,
        name: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !window.has_active_dialog(cx) {
            manage::open(&self.extending.known, name, window, cx);
        }
    }

    /// Something has happened to an extension that the user should know, also if they're busy with
    /// something else.
    fn note_about(
        &self,
        name: &str,
        text: String,
        label: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        struct About;

        let (known, name) = (self.extending.known.clone(), name.to_owned());
        let id = SharedString::from(name.clone());
        let note = Notification::new()
            .id1::<About>(id)
            .message(text)
            .action(move |_, _, cx| {
                let (known, name) = (known.clone(), name.clone());
                Button::new("about-extension")
                    .outline()
                    .label(label)
                    .on_click(cx.listener(move |note, _, window, cx| {
                        note.dismiss(window, cx);
                        manage::open(&known, Some(&name), window, cx);
                    }))
            });
        window.push_notification(note, cx);
        self.paint_soon();
    }

    pub(super) fn heard_of_extensions(
        &mut self,
        news: &News,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match news {
            News::Suggested(suggested) => self.suggest_theme(suggested, window, cx),
            News::WentBack(name) if self.area().read(cx).is_waiting_for(name, cx) => {}
            News::WentBack(name) => {
                let known = self.extending.known.read(cx);
                let setback = known.get(name).and_then(|it| it.setback.clone());
                let Some(setback) = setback else { return };
                let broken = setback.version;
                let text = match setback.now {
                    Some(now) => format!(
                        "Version {broken} of the extension {name} didn't work, so version {now} is \
                         back."
                    ),
                    None => format!("The extension {name} doesn't work, so it's off."),
                };
                self.note_about(name, text, "Why?", window, cx);
            }
            News::NeedsSecret(name) => {
                let known = self.extending.known.read(cx);
                let missing = known.get(name).map(|it| it.missing_secrets.join(" and "));
                let text = format!(
                    "The extension {name} needs {}.",
                    missing.unwrap_or_default()
                );
                self.note_about(name, text, "Enter it", window, cx);
            }
            News::Changed | News::Panels(_) => {}
        }
    }

    /// Shows a panel, and goes there.
    pub(super) fn open_panel(
        &mut self,
        name: PanelName,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let area = self.extending.area.clone();
        area.update(cx, |area, cx| area.open(name, cx));
        // It's only there once it has been drawn.
        cx.defer_in(window, move |_, window, cx| {
            area.update(cx, |area, cx| area.focus(window, cx));
        });
    }

    /// The key of a panel does the same with it as the one for all panels.
    fn toggle_panel(&mut self, name: PanelName, window: &mut Window, cx: &mut Context<Self>) {
        let area = self.extending.area.read(cx);
        match area.current(cx).as_ref() == Some(&name) && area.has_focus(window, cx) {
            true => self.toggle_panels(window, cx),
            false => self.open_panel(name, window, cx),
        }
    }

    /// One key for all: it opens the panels, goes there, and closes them.
    pub(super) fn toggle_panels(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let area = self.extending.area.clone();
        let has_focus = area.read(cx).has_focus(window, cx);
        self.state.panels.is_open = !has_focus;
        self.save_soon(cx);
        cx.notify();
        match has_focus {
            true => self.focus_pane(window, cx),
            false => cx.defer_in(window, move |_, window, cx| {
                area.update(cx, |area, cx| area.focus(window, cx));
            }),
        }
    }

    /// The same for the mouse, which needs no way to go there.
    fn click_panels(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.panels.is_open = !self.state.panels.is_open;
        if !self.state.panels.is_open && self.extending.area.read(cx).has_focus(window, cx) {
            self.focus_pane(window, cx);
        }
        self.save_soon(cx);
        cx.notify();
    }

    /// How wide the panels are, if there's enough space for them.
    fn width_of_panels(&self, window: &Window, cx: &App) -> Option<f32> {
        let list = match self.state.list.is_open {
            true => self.state.list.width,
            false => 0.0,
        };
        let most = f32::from(window.viewport_size().width) - list - LEAST_FOR_SESSION;
        let is_there = self.state.panels.is_open
            && self.pane().is_some()
            && most >= NARROWEST
            && !self.extending.known.read(cx).is_safe();
        is_there.then(|| self.state.panels.width.clamp(NARROWEST, most))
    }

    /// The session, and the panels beside it. They're never above it: an approval only counts if
    /// nothing has covered the question.
    pub(super) fn with_panels(
        &self,
        session: impl IntoElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let width = self.width_of_panels(window, cx);
        let (area, is_visible) = (self.extending.area.clone(), width.is_some());
        cx.defer(move |cx| area.update(cx, |area, cx| area.set_visible(is_visible, cx)));
        let panels = width.map(|width| {
            div()
                .relative()
                .flex_none()
                .w(px(width))
                .h_full()
                .border_l_1()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(self.extending.area.clone())
                .child(self.handle_of_panels(cx))
        });
        div()
            .size_full()
            .flex()
            .child(div().flex_1().min_w_0().h_full().child(session))
            .children(panels)
    }

    fn handle_of_panels(&self, cx: &mut Context<Self>) -> Div {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(-HANDLE / 2.0))
            .w(px(HANDLE))
            .cursor(CursorStyle::ResizeLeftRight)
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.dragging = Some(Drag::Panels);
                    cx.notify();
                }),
            )
    }

    pub(super) fn drag_panels(&mut self, x: f32, window: &Window, cx: &mut Context<Self>) {
        let width = f32::from(window.viewport_size().width) - x;
        self.state.panels.width = width.clamp(NARROWEST, WIDEST_LIST * 2.0);
        self.save_soon(cx);
        cx.notify();
    }

    /// Without any panel, there's no button either.
    pub(super) fn panels_button(&self, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let is_open = self.width_of_panels(window, cx).is_some();
        let has_panels = !self.extending.known.read(cx).panels().is_empty();
        if !is_open && !has_panels {
            return None;
        }
        let text = match (is_open, self.state.panels.is_open) {
            (true, _) => "Hide the panels",
            (false, true) => "The window is too narrow for the panels",
            (false, false) => "Show the panels",
        };
        let button = Button::new("toggle-panels")
            .ghost()
            .small()
            .tab_stop(false)
            .icon(Icon::Panels.in_button())
            .tooltip(tip(text, &commands::TogglePanels))
            .on_click(cx.listener(|this, _, window, cx| this.click_panels(window, cx)));
        Some(div().occlude().child(button))
    }
}

/// On a Mac, text fields need other keys, and nobody has made a list of those yet.
#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use gpui_kit::TestAppContext;
    use kedge_link::extensions::keys::{every, is_taken};
    use kedge_panels::keys;

    use crate::{
        settings::Settings,
        view::{self, look::Fonts},
    };

    /// Windows leaves these to extensions.
    const ONLY_ON_LINUX: [&str; 2] = ["alt-shift-up", "alt-shift-down"];

    /// The host tells an author if a key can't have an effect, without asking any window.
    #[gpui_kit::test]
    fn the_host_knows_which_keys_are_taken(cx: &mut TestAppContext) {
        cx.update(|cx| {
            view::init(Settings::default(), Fonts::find(), true, cx);
            kedge_panels::area::init(cx);
            let is_right = |key: &String| match ONLY_ON_LINUX.contains(&&**key) {
                true => is_taken(key),
                false => is_taken(key) == keys::is_taken(key, cx),
            };
            let wrong = every().filter(|key| !is_right(key));
            let wrong: Vec<String> = wrong.collect();
            assert!(
                wrong.is_empty(),
                "`TAKEN` in `kedge-extension-messages` isn't right about these: {wrong:?}"
            );
        });
    }
}
