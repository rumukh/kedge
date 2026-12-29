//! What extensions add to the window. Everything about them is in `sepulkit-panels`, and this is only
//! where it meets the rest of the window.

use std::{
    path::Path,
    time::{Duration, Instant},
};

use gpui_kit::{
    App, AppContext as _, Context, CursorStyle, Div, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, SharedString, Styled as _, Task, Window,
    component::{
        ActiveTheme as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        notification::Notification,
    },
    div, px,
};
use sepulkit_core::id::PromptId;
use sepulkit_panels::{
    Area, Extensions, Held, News, PanelName,
    area::{self, Event, Place},
    commands::{Order, WhenOver},
    door::Door,
    keys::{self, Keyed, Pressed},
    manage,
};
use sepulkit_transcript::{link::Target, view::icon::Icon};

use super::{Drag, Frame, WIDEST_LIST};
use crate::{
    key::HostId,
    link::Link,
    settings::Settings,
    store::{Loaded, Panels, Store},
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
    /// Those of each host with a session that was on the screen. The ones of this computer come first.
    known: Vec<(HostId, Entity<Extensions>)>,
    area: Entity<Area>,
    /// Whether the keys went to a panel, the last time that they went anywhere.
    had_focus: bool,
    has_crashed: bool,
    /// Whoever holds a key wants what it does only once.
    key: Held<Pressed>,
    /// Removes the note about new colours after a while.
    pub(super) colours: Task<()>,
}

impl Extending {
    pub fn new(hosts: &Entity<Hosts>, window: &mut Window, cx: &mut Context<Frame>) -> Self {
        area::init(cx);
        let link = hosts.read(cx).here().link.clone();
        let known = follow(HostId::here(), link, window, cx);
        let area = cx.new(|cx| Area::new(known.clone(), window, cx));
        cx.subscribe_in(hosts, window, |this, _, extended, window, cx| {
            this.take_extended(extended, window, cx);
        })
        .detach();
        cx.subscribe_in(&area, window, |this, _, event, window, cx| {
            this.area_wants(event, window, cx);
        })
        .detach();
        cx.observe(&area, |this, _, _| this.paint_soon()).detach();
        Self {
            known: vec![(HostId::here(), known)],
            area,
            had_focus: false,
            has_crashed: false,
            key: Held::default(),
            colours: Task::ready(()),
        }
    }

    fn here(&self) -> &Entity<Extensions> {
        &self.known[0].1
    }

    fn of(&self, host: &HostId) -> Option<&Entity<Extensions>> {
        let mut known = self.known.iter();
        Some(&known.find(|(id, _)| id == host)?.1)
    }
}

/// Asks a host for its extensions, and for what changes about them.
fn follow(
    host: HostId,
    link: Link,
    window: &mut Window,
    cx: &mut Context<Frame>,
) -> Entity<Extensions> {
    let is_safe = cx.global::<Settings>().safe_mode;
    let known = cx.new(|cx| Extensions::new(Door::new(link), is_safe, cx));
    cx.observe(&known, |this, known, cx| {
        keys::bind(&known, WINDOW, cx);
        this.be_as_safe(&known, cx);
        this.follow_themes(cx);
        cx.notify();
    })
    .detach();
    cx.subscribe_in(&known, window, move |this, known, news, window, cx| {
        this.heard_of_extensions(&host, known, news, window, cx);
    })
    .detach();
    known
}

impl Frame {
    /// Those of each host that the window has asked for them.
    pub fn known_extensions(&self) -> &[(HostId, Entity<Extensions>)] {
        &self.extending.known
    }

    /// Where the panels are.
    pub fn area(&self) -> &Entity<Area> {
        &self.extending.area
    }

    /// The same panels as before. The window that was there until now may just have changed whether
    /// there are any.
    pub(super) fn restore_panels(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_safe = cx.global::<Settings>().safe_mode;
        for (_, known) in &self.extending.known {
            known.update(cx, |known, cx| known.set_safe(is_safe, cx));
        }
        let Panels { tabs, texts, .. } = self.state.panels.clone();
        self.area()
            .update(cx, |area, cx| area.restore(tabs, texts, window, cx));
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

    /// Safe mode is about the whole window, wherever the user has switched it on or off.
    fn be_as_safe(&self, changed: &Entity<Extensions>, cx: &mut Context<Self>) {
        let is_safe = changed.read(cx).is_safe();
        if is_safe == cx.global::<Settings>().safe_mode {
            return;
        }
        change_settings(cx, |settings| settings.safe_mode = is_safe);
        for (_, known) in &self.extending.known {
            known.update(cx, |known, cx| known.set_safe(is_safe, cx));
        }
    }

    pub(super) fn safe_notice(&self, cx: &App) -> Option<Notice> {
        let extensions = self.extending.here();
        extensions.read(cx).is_safe().then(|| Notice::Safe {
            extensions: extensions.clone(),
            has_crashed: self.extending.has_crashed,
        })
    }

    /// Those of the host of the session on the screen, if the user can do something with them.
    pub(super) fn shown_extensions(&self, cx: &App) -> Option<&Entity<Extensions>> {
        let Some(pane) = self.pane().map(|pane| pane.read(cx)) else {
            return Some(self.extending.here());
        };
        let known = self.extending.of(&pane.key.host)?;
        pane.host(cx).can_change().then_some(known)
    }

    /// Nobody asks a host for its extensions before one of its sessions is on the screen.
    fn extensions_of(
        &mut self,
        host: &HostId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Extensions> {
        if let Some(known) = self.extending.of(host) {
            return known.clone();
        }
        let link = self.hosts.read(cx).get(host).link.clone();
        let known = follow(host.clone(), link, window, cx);
        self.extending.known.push((host.clone(), known.clone()));
        known
    }

    /// The user can still decide on which device a new session should be, so this may not be the
    /// first time.
    pub(super) fn extend(
        &mut self,
        pane: &Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host = pane.read(cx).key.host.clone();
        let known = self.extensions_of(&host, window, cx);
        pane.update(cx, |pane, cx| pane.extend(&known, cx));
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
        let host = pane.read(cx).key.host.clone();
        let door = self.extensions_of(&host, window, cx).read(cx).door.clone();
        let when_over = prompt.map(|prompt| {
            // The pane stays as long as this does, also if the user goes somewhere else.
            let pane = pane.clone();
            let tell = move |end, cx: &mut App| {
                pane.update(cx, |pane, cx| pane.command_ended(prompt, end, cx));
            };
            Box::new(tell) as WhenOver
        });
        sepulkit_panels::commands::run(&door, order, when_over, window, cx);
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
        let known = self.shown_extensions(cx).map(|known| known.read(cx));
        match known.and_then(|known| keys::find(known, pressed, cx)) {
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
        let Some(known) = self.extending.of(&extended.host).cloned() else {
            return;
        };
        self.paint_soon();
        known.update(cx, |known, cx| known.take(&extended.update, cx));
        let area = &self.extending.area;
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
        let place = pane.and_then(|pane| pane.host(cx).place());
        if let Some(refusal) = place.and_then(|place| files::refusal(&target, place)) {
            return window.push_notification(Notification::error(refusal), cx);
        }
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

    /// The panels are about the session on the screen. They come from the extensions of its host.
    pub(super) fn tell_session(&self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.pane().map(|pane| pane.read(cx));
        // A new one isn't there yet.
        let session = pane.filter(|pane| !pane.is_new());
        let session = session.map(|pane| pane.key.id().to_owned());
        let obstacle = pane.and_then(|pane| pane.host(cx).only_watched());
        let obstacle = obstacle.map(|why| format!("{why} So there are no panels."));
        let extensions = pane.and_then(|pane| self.extending.of(&pane.key.host));
        let extensions = extensions.unwrap_or(self.extending.here()).clone();
        let place = Place {
            session: session.as_deref(),
            extensions: &extensions,
            obstacle,
        };
        let area = &self.extending.area;
        area.update(cx, |area, cx| area.set_place(place, window, cx));
    }

    /// The page with all of them. With a name, it's about this one.
    pub(super) fn show_extensions(
        &self,
        name: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        let shown = self.shown_extensions(cx).cloned();
        let place = self.pane().and_then(|pane| pane.read(cx).host(cx).place());
        let place = place.filter(|_| shown.is_some()).map(str::to_owned);
        let extensions = shown.unwrap_or_else(|| self.extending.here().clone());
        manage::open(&extensions, name, place.as_deref(), window, cx);
    }

    /// Something has happened to an extension that the user should know, also if they're busy with
    /// something else. `place` is the name of its device, if that's another one.
    fn note_about(
        &self,
        (known, name, place): (&Entity<Extensions>, &str, Option<String>),
        text: String,
        label: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        struct About;

        let (known, name) = (known.clone(), name.to_owned());
        let id = SharedString::from(format!("{name} {}", place.as_deref().unwrap_or_default()));
        let note = Notification::new()
            .id1::<About>(id)
            .message(text)
            .action(move |_, _, cx| {
                let (known, name, place) = (known.clone(), name.clone(), place.clone());
                Button::new("about-extension")
                    .outline()
                    .label(label)
                    .on_click(cx.listener(move |note, _, window, cx| {
                        note.dismiss(window, cx);
                        manage::open(&known, Some(&name), place.as_deref(), window, cx);
                    }))
            });
        window.push_notification(note, cx);
        self.paint_soon();
    }

    fn heard_of_extensions(
        &mut self,
        host: &HostId,
        known: &Entity<Extensions>,
        news: &News,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from = self.hosts.read(cx).get(host);
        // Whoever only watches can't do anything about it.
        if !from.can_change() {
            return;
        }
        let (on, place) = (from.on(), from.place().map(str::to_owned));
        self.area()
            .update(cx, |area, cx| area.hear_of_others(known, news, cx));
        match news {
            News::Suggested(suggested) => self.suggest_theme(host, suggested, window, cx),
            News::WentBack(name) => {
                let is_shown = self.shown_extensions(cx) == Some(known);
                if is_shown && self.area().read(cx).is_waiting_for(name, cx) {
                    return;
                }
                let setback = known.read(cx).get(name).and_then(|it| it.setback.clone());
                let Some(setback) = setback else { return };
                let broken = setback.version;
                let text = match setback.now {
                    Some(now) => format!(
                        "Version {broken} of the extension {name}{on} didn't work, so version {now} \
                         is back."
                    ),
                    None => format!("The extension {name}{on} doesn't work, so it's off."),
                };
                self.note_about((known, name, place), text, "Why?", window, cx);
            }
            News::NeedsSecret(name) => {
                let listed = known.read(cx).get(name);
                let missing = listed.map(|it| it.missing_secrets.join(" and "));
                let missing = missing.unwrap_or_default();
                let text = format!("The extension {name}{on} needs {missing}.");
                self.note_about((known, name, place), text, "Enter it", window, cx);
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

    /// Without the focus, no key would do anything.
    pub(super) fn find_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Dialogs see to that themselves.
        if window.has_active_dialog(cx) || self.focus_viewer(window, cx) {
            return;
        }
        // Whoever was in a panel stays there. What they write isn't for the agent.
        let area = self.extending.area.clone();
        let has_place = self.width_of_panels(window, cx).is_some();
        match self.extending.had_focus && has_place && area.read(cx).panel(cx).is_some() {
            true => area.update(cx, |area, cx| area.focus(window, cx)),
            false => self.focus_pane(window, cx),
        }
    }

    /// Call this after every picture. `focused` had the focus when that was begun.
    pub(super) fn look_after_focus(
        &mut self,
        focused: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.focused(cx) != focused {
            // If it changes while GPUI paints, that doesn't ask for another picture. Without one,
            // there's no cursor, and what the user writes goes nowhere.
            window.refresh();
        } else if (self.focus.is_focused(window) && self.pane().is_some())
            || self.viewer_lacks_focus(window, cx)
        {
            // It's back from a dialog, or somebody has clicked on nothing, and the frame itself can't
            // do anything with it. Or it's below a large image, where nobody sees it.
            self.find_focus(window, cx);
        } else if self.focus.contains_focused(window, cx) {
            self.extending.had_focus = self.extending.area.read(cx).has_focus(window, cx);
        } else {
            // GPUI only says once that something has lost it. What got it then may be gone, too.
            self.find_focus(window, cx);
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
            && !self.extending.here().read(cx).is_safe();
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
        let shown = self.shown_extensions(cx).map(|known| known.read(cx));
        let has_panels = shown.is_some_and(|known| !known.panels().is_empty());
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

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;
    use sepulkit_link::extensions::keys::{every, is_taken};
    use sepulkit_panels::keys;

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
            sepulkit_panels::area::init(cx);
            let is_right = |key: &String| match ONLY_ON_LINUX.contains(&&**key) {
                true => is_taken(key),
                false => is_taken(key) == keys::is_taken(key, cx),
            };
            let wrong = every().filter(|key| !is_right(key));
            let wrong: Vec<String> = wrong.collect();
            assert!(
                wrong.is_empty(),
                "`TAKEN` in `sepulkit-extension-messages` isn't right about these: {wrong:?}"
            );
        });
    }
}
