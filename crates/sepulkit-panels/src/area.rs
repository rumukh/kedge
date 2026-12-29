//! The place for panels, next to the session.
//!
//! The same panels stay open for all sessions, and each session has its own content in them. What's
//! around a panel belongs to the window, so everybody sees that it comes from an extension, and from
//! which one.

use std::collections::BTreeMap;

use ahp_types::common::Uri;
use gpui_kit::{
    base::TestSupportExt as _,
    component::{
        ActiveTheme as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    },
    prelude::*,
    *,
};
use sepulkit_link::extensions::{self as link, Listed};
use sepulkit_transcript::{link::Target, view::icon::Icon};
use serde::{Deserialize, Serialize};

use crate::{
    extensions::{Extensions, News, PanelName},
    look::Look as _,
    panel::{self, Panel},
    reader::Update,
};

/// So many panels stay as they are, so that going back to a session takes no time.
const KEPT: usize = 24;

/// So many texts of the user are saved. Nobody writes in this many fields.
const MOST_TEXTS: usize = 50;

/// So many sessions can have a panel for the user while something else is on the screen.
const MOST_LATER: usize = 50;

const CONTEXT: &str = "Panels";

actions!(panels, [Leave]);

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Leave, Some(CONTEXT))]);
}

/// What was open when the user left.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tabs {
    pub open: Vec<PanelName>,
    pub current: Option<PanelName>,
}

/// What the user has written into a field, as long as nobody else has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Written {
    /// The panel in its session, see [`link::Panel`].
    pub channel: Uri,
    pub field: String,
    pub text: String,
}

pub enum Event {
    /// The user wants to go there.
    Open(Target),
    /// Other panels are open now, or the user has written something into one.
    Changed,
    /// Somebody wants to show a panel, so there has to be a place for it.
    Show,
    /// The user is done here.
    Leave,
    /// The user wants to know more about this extension, or about all of them.
    About(Option<String>),
}

/// What the panels are about.
pub struct Place<'a> {
    /// The name of the session on the screen: what comes after `ahp-session:/`. A new one has none
    /// yet.
    pub session: Option<&'a str>,
    /// Those of its host.
    pub extensions: &'a Entity<Extensions>,
    /// Why the user can't have panels there.
    pub obstacle: Option<String>,
}

pub struct Area {
    extensions: Entity<Extensions>,
    /// See [`Place`].
    session: Option<String>,
    obstacle: Option<SharedString>,
    is_visible: bool,
    tabs: Tabs,
    /// The one that the user has looked at last comes first.
    kept: Vec<Entity<Panel>>,
    /// What the user has written in an earlier window, until its panel is here.
    texts: Vec<Written>,
    /// Panels that open once their session is on the screen. The latest are at the end.
    later: Vec<(String, PanelName)>,
    focus: FocusHandle,
    _heard: Subscription,
}

impl EventEmitter<Event> for Area {}

impl Area {
    pub fn new(
        extensions: Entity<Extensions>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let heard = Self::listen(&extensions, window, cx);
        Self {
            extensions,
            session: None,
            obstacle: None,
            is_visible: false,
            tabs: Tabs::default(),
            kept: Vec::new(),
            texts: Vec::new(),
            later: Vec::new(),
            focus: cx.focus_handle(),
            _heard: heard,
        }
    }

    fn listen(
        extensions: &Entity<Extensions>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(extensions, window, |this, _, news, _, cx| {
            this.extensions_changed(news, cx);
        })
    }

    pub fn tabs(&self) -> &Tabs {
        &self.tabs
    }

    /// What the user has written and that's nowhere else. The latest are at the end.
    pub fn texts(&self, cx: &App) -> Vec<Written> {
        let kept = self.kept.iter().rev().flat_map(|panel| {
            let panel = panel.read(cx);
            let texts = panel.texts(cx).into_iter();
            texts.map(|(field, text)| Written {
                channel: panel.channel().to_owned(),
                field,
                text,
            })
        });
        let mut texts: Vec<Written> = self.texts.iter().cloned().chain(kept).collect();
        let surplus = texts.len().saturating_sub(MOST_TEXTS);
        texts.drain(..surplus);
        texts
    }

    /// Shows the same panels as before, with what the user had written there.
    pub fn restore(
        &mut self,
        tabs: Tabs,
        texts: Vec<Written>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tabs = tabs;
        self.texts = texts;
        for panel in self.kept.clone() {
            let texts = self.take_texts(panel.read(cx).channel());
            panel.update(cx, |panel, cx| panel.restore(texts, window, cx));
        }
        self.follow_current(cx);
        cx.notify();
    }

    fn take_texts(&mut self, channel: &str) -> BTreeMap<String, String> {
        let texts = self.texts.extract_if(.., |it| it.channel == channel);
        texts.map(|it| (it.field, it.text)).collect()
    }

    /// Something that the host has said.
    pub fn take(&mut self, update: &Update, window: &mut Window, cx: &mut Context<Self>) {
        let (Update::Panel { channel, .. } | Update::Trouble { channel, .. }) = update else {
            return;
        };
        let Some(panel) = self.kept(channel, cx) else {
            return;
        };
        panel.update(cx, |panel, cx| match update {
            Update::Panel {
                shown, is_start, ..
            } => panel.show(shown.clone(), *is_start, window, cx),
            Update::Trouble { problem, .. } => panel.set_trouble(Some(problem.clone()), cx),
            Update::Extensions(_) | Update::Suggested(_) => {}
        });
    }

    fn kept(&self, channel: &str, cx: &App) -> Option<Entity<Panel>> {
        let mut kept = self.kept.iter();
        let panel = kept.find(|panel| panel.read(cx).channel() == channel);
        panel.cloned()
    }

    fn extensions_changed(&mut self, news: &News, cx: &mut Context<Self>) {
        match news {
            News::Changed => {
                self.follow_current(cx);
                cx.notify();
            }
            _ => self.look_for_new(&self.extensions.clone(), news, cx),
        }
    }

    /// The same for those of a device whose session isn't on the screen. Something in there can be for the
    /// user once they go there.
    pub fn hear_of_others(
        &mut self,
        extensions: &Entity<Extensions>,
        news: &News,
        cx: &mut Context<Self>,
    ) {
        if self.extensions != *extensions {
            self.look_for_new(extensions, news, cx);
        }
    }

    fn look_for_new(
        &mut self,
        extensions: &Entity<Extensions>,
        news: &News,
        cx: &mut Context<Self>,
    ) {
        match news {
            News::Suggested(suggested) => {
                let session = suggested.session.strip_prefix("ahp-session:/");
                if let Some((session, panel)) = session.zip(suggested.panel.clone()) {
                    let extension = suggested.extension.clone();
                    self.open_in(session, PanelName { extension, panel }, cx);
                }
            }
            // Whoever has asked an agent for a panel wants to see it.
            News::Panels(new) => {
                let mut first: BTreeMap<String, PanelName> = BTreeMap::new();
                let extensions = extensions.read(cx);
                for name in new {
                    let extension = extensions.get(&name.extension);
                    if let Some(author) = extension.and_then(|it| it.author.session.clone()) {
                        first.entry(author).or_insert_with(|| name.clone());
                    }
                }
                for (session, name) in first {
                    self.open_in(&session, name, cx);
                }
            }
            News::Changed | News::WentBack(_) | News::NeedsSecret(_) => {}
        }
    }

    /// Opens a panel that's about this session, or as soon as the user goes there. While an agent
    /// makes something, they often do something else.
    fn open_in(&mut self, session: &str, name: PanelName, cx: &mut Context<Self>) {
        if self.session.as_deref() == Some(session) {
            return self.open(name, cx);
        }
        self.later.retain(|(it, _)| it != session);
        self.later.push((session.to_owned(), name));
        let surplus = self.later.len().saturating_sub(MOST_LATER);
        self.later.drain(..surplus);
    }

    // --- What's visible

    pub fn is_visible(&self) -> bool {
        self.is_visible
    }

    /// Maybe another session is on the screen now, or the user may do something else with it.
    pub fn set_place(&mut self, place: Place<'_>, window: &mut Window, cx: &mut Context<Self>) {
        let session = place.session.filter(|_| place.obstacle.is_none());
        let obstacle = place.obstacle.map(SharedString::from);
        let is_same = self.extensions == *place.extensions
            && self.session.as_deref() == session
            && self.obstacle == obstacle;
        if is_same {
            return;
        }
        if self.extensions != *place.extensions {
            self.extensions = place.extensions.clone();
            self._heard = Self::listen(&self.extensions, window, cx);
        }
        self.session = session.map(str::to_owned);
        self.obstacle = obstacle;
        let mut due = self.later.extract_if(.., |(it, _)| Some(&**it) == session);
        if let Some((_, name)) = due.next() {
            drop(due);
            return self.open(name, cx);
        }
        drop(due);
        self.follow_current(cx);
        cx.notify();
    }

    /// Whether there's a place for it. If not, no extension has to draw anything.
    pub fn set_visible(&mut self, is_visible: bool, cx: &mut Context<Self>) {
        if self.is_visible != is_visible {
            self.is_visible = is_visible;
            self.follow_current(cx);
            cx.notify();
        }
    }

    /// The open panels that exist. One that comes back later is where it was.
    fn open_panels(&self, cx: &App) -> Vec<(PanelName, SharedString)> {
        if self.obstacle.is_some() {
            return Vec::new();
        }
        let extensions = self.extensions.read(cx);
        let open = self.tabs.open.iter();
        let open = open.filter_map(|name| Some((name.clone(), extensions.title(name)?)));
        open.collect()
    }

    /// The one on top.
    pub fn current(&self, cx: &App) -> Option<PanelName> {
        let open = self.open_panels(cx);
        let current = self.tabs.current.as_ref();
        let mut names = open.iter().map(|(name, _)| name);
        let found = current.filter(|current| names.any(|name| name == *current));
        found.or(open.first().map(|(name, _)| name)).cloned()
    }

    /// The panel that the user looks at.
    pub fn panel(&self, cx: &App) -> Option<Entity<Panel>> {
        let channel = self.channel(&self.current(cx)?)?;
        self.kept(&channel, cx)
    }

    /// Whether the user has just done something with this extension in the visible panel. Then the
    /// answer comes there.
    pub fn is_waiting_for(&self, extension: &str, cx: &App) -> bool {
        let panel = self.panel(cx).filter(|_| self.is_visible);
        panel.is_some_and(|panel| {
            let panel = panel.read(cx);
            panel.extension() == extension && panel.is_waiting()
        })
    }

    /// Whether the user has done something in any of the panels that has no answer yet.
    pub fn is_waiting(&self, cx: &App) -> bool {
        self.kept.iter().any(|panel| panel.read(cx).is_waiting())
    }

    fn channel(&self, name: &PanelName) -> Option<Uri> {
        let channel = link::Panel {
            extension: &name.extension,
            panel: &name.panel,
            session: self.session.as_deref()?,
        };
        Some(channel.uri())
    }

    /// Extensions only keep the panel up to date that the user looks at.
    fn follow_current(&mut self, cx: &mut Context<Self>) {
        let current = self.current(cx).filter(|_| self.is_visible);
        let channel = current.as_ref().and_then(|name| self.channel(name));
        for panel in &self.kept {
            if channel.as_deref() != Some(panel.read(cx).channel()) {
                panel.update(cx, |panel, _| panel.leave());
            }
        }
        let (Some(name), Some(channel)) = (current, channel) else {
            return;
        };
        let mut kept = self.kept.iter();
        let place = kept.position(|panel| panel.read(cx).channel() == channel);
        let panel = match place {
            Some(place) => self.kept.remove(place),
            None => self.make(channel, &name, cx),
        };
        panel.update(cx, Panel::follow);
        self.kept.insert(0, panel);
        let mut count = 0;
        self.kept.retain(|panel| {
            count += 1;
            count <= KEPT || panel.read(cx).is_needed(cx)
        });
    }

    fn make(&mut self, channel: Uri, name: &PanelName, cx: &mut Context<Self>) -> Entity<Panel> {
        let door = self.extensions.read(cx).door.clone();
        let texts = self.take_texts(&channel);
        let panel = cx.new(|cx| Panel::new(channel, &name.extension, texts, door, cx));
        cx.subscribe(&panel, |_, _, event: &panel::Event, cx| match event {
            panel::Event::Open(target) => cx.emit(Event::Open(target.clone())),
            panel::Event::Changed => cx.notify(),
            panel::Event::Written => cx.emit(Event::Changed),
        })
        .detach();
        panel
    }

    // --- What the user does

    /// Shows this panel, and opens it if it isn't open yet.
    pub fn open(&mut self, name: PanelName, cx: &mut Context<Self>) {
        if !self.tabs.open.contains(&name) {
            self.tabs.open.push(name.clone());
        }
        self.tabs.current = Some(name);
        cx.emit(Event::Show);
        self.tabs_changed(cx);
    }

    fn close(&mut self, name: &PanelName, cx: &mut Context<Self>) {
        let open = self.open_panels(cx);
        let place = open.iter().position(|(it, _)| it == name);
        if self.tabs.current.as_ref() == Some(name) {
            let next = place.and_then(|place| match place {
                0 => open.get(1),
                _ => open.get(place - 1),
            });
            self.tabs.current = next.map(|(name, _)| name.clone());
        }
        self.tabs.open.retain(|it| it != name);
        self.tabs_changed(cx);
    }

    fn tabs_changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(Event::Changed);
        self.follow_current(cx);
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let focus = match self.panel(cx) {
            Some(panel) => panel.focus_handle(cx),
            None => self.focus.clone(),
        };
        window.focus(&focus, cx);
    }

    /// Whoever was working in one panel goes on in the next one, and not in the prompt.
    fn pass_focus_on(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_focus(window, cx) {
            // It's only there once it has been drawn.
            cx.defer_in(window, |this, window, cx| this.focus(window, cx));
        }
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    fn refresh(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.panel(cx) {
            panel.update(cx, |panel, cx| panel.refresh(window, cx));
        }
    }

    // --- How it looks

    fn head(&self, current: Option<&PanelName>, cx: &mut Context<Self>) -> Div {
        let open = self.open_panels(cx);
        let tabs = open.into_iter().enumerate().map(|(index, (name, title))| {
            let is_current = current == Some(&name);
            self.tab(index, name, title, is_current, cx)
        });
        let tabs: Vec<_> = tabs.collect();
        let theme = cx.theme();
        div()
            .flex_none()
            .w_full()
            .h(cx.space(2.5))
            .pr(cx.space(0.4))
            .flex()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .id("tabs")
                    .role(accesskit::Role::TabList)
                    .min_w_0()
                    .h_full()
                    .flex()
                    .overflow_x_scroll()
                    .children(tabs),
            )
            .children(self.obstacle.is_none().then(|| self.add_button(cx)))
            .child(div().flex_1())
            .children(current.and_then(|name| self.refresh_button(name, cx)))
            .children(current.map(|name| Self::menu_button(name.clone(), cx)))
    }

    fn tab(
        &self,
        index: usize,
        name: PanelName,
        title: SharedString,
        is_current: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (color, line) = match is_current {
            true => (theme.foreground, theme.primary),
            false => (cx.quiet(), transparent_black()),
        };
        let choose = {
            let name = name.clone();
            cx.listener(move |this, _, window, cx| {
                this.tabs.current = Some(name.clone());
                this.tabs_changed(cx);
                this.pass_focus_on(window, cx);
            })
        };
        let group = SharedString::from(format!("tab-{index}"));
        let close = cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.close(&name, cx);
            this.pass_focus_on(window, cx);
        });
        let close = Button::new(("close-tab", index))
            .ghost()
            .xsmall()
            .tab_stop(false)
            .icon(Icon::Cross.in_button())
            .tooltip("Close it")
            .on_click(close);
        // It needs its place also when nobody sees it, or the others would move.
        let close = div()
            .when(!is_current, |close| {
                close
                    .invisible()
                    .group_hover(group.clone(), |close| close.visible())
            })
            .child(close);
        div()
            .id(("tab", index))
            .test_support()
            .role(accesskit::Role::Tab)
            .aria_label(title.clone())
            .aria_selected(is_current)
            .group(group)
            .flex_none()
            .h_full()
            .pl(cx.space(0.9))
            .pr(cx.space(0.2))
            .flex()
            .items_center()
            .gap(cx.space(0.2))
            .border_b_2()
            .border_color(line)
            .text_size(cx.small())
            .text_color(color)
            .cursor_pointer()
            .hover(|tab| tab.text_color(theme.foreground))
            .child(div().max_w(cx.space(12.0)).truncate().child(title))
            .child(close)
            .on_click(choose)
    }

    /// The panels that aren't open.
    fn others(&self, cx: &App) -> Vec<(PanelName, SharedString)> {
        let extensions = self.extensions.read(cx);
        let mut all = extensions.panels();
        all.retain(|name| !self.tabs.open.contains(name));
        let titled = all.into_iter().filter_map(|name| {
            let title = extensions.title(&name)?;
            Some((name, title))
        });
        titled.collect()
    }

    fn add_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let others = self.others(cx);
        let this = cx.weak_entity();
        Button::new("add-panel")
            .ghost()
            .xsmall()
            .tab_stop(false)
            .icon(Icon::Add.in_button())
            .tooltip("Other panels")
            .dropdown_menu(move |menu, _, _| {
                let menu = others.iter().fold(menu, |menu, (name, title)| {
                    let (this, name) = (this.clone(), name.clone());
                    let label = format!("{title}  ({})", name.extension);
                    menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| this.open(name.clone(), cx));
                    }))
                });
                let menu = match menu.is_empty() {
                    true => menu.label("There are no others"),
                    false => menu,
                };
                let this = this.clone();
                let all = PopupMenuItem::new("All extensions…").on_click(move |_, _, cx| {
                    let _ = this.update(cx, |_, cx| cx.emit(Event::About(None)));
                });
                menu.separator().item(all)
            })
    }

    fn refresh_button(&self, name: &PanelName, cx: &mut Context<Self>) -> Option<Button> {
        let extension = self.extensions.read(cx).get(&name.extension)?;
        let mut panels = extension.manifest.panels.iter();
        let panel = panels.find(|panel| panel.name == name.panel)?;
        panel.refresh?;
        let is_refreshing = self
            .panel(cx)
            .is_some_and(|panel| panel.read(cx).is_refreshing());
        let icon = if is_refreshing {
            Icon::Clock
        } else {
            Icon::Again
        };
        Some(
            Button::new("refresh")
                .ghost()
                .xsmall()
                .tab_stop(false)
                .icon(icon.in_button())
                .tooltip("Get what's new")
                .on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx))),
        )
    }

    fn menu_button(name: PanelName, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        Button::new("panel-menu")
            .ghost()
            .xsmall()
            .tab_stop(false)
            .icon(Icon::More.in_button())
            .tooltip("What you can do with this panel")
            .dropdown_menu(move |menu: PopupMenu, _, _| {
                let about = {
                    let (this, extension) = (this.clone(), name.extension.clone());
                    let label = format!("About {extension}…");
                    PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        let extension = Some(extension.clone());
                        let _ = this.update(cx, |_, cx| cx.emit(Event::About(extension)));
                    })
                };
                let close = {
                    let (this, name) = (this.clone(), name.clone());
                    PopupMenuItem::new("Close this panel").on_click(move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| this.close(&name, cx));
                    })
                };
                menu.item(about).item(close)
            })
    }

    /// Whatever is above this line can look like anything, so it says who has drawn it.
    fn foot(extension: &Listed, cx: &App) -> Div {
        let text = format!("From the extension {}", extension.manifest.name);
        div()
            .flex_none()
            .w_full()
            .px(cx.space(0.9))
            .py(cx.space(0.3))
            .border_t_1()
            .border_color(cx.theme().border)
            .text_size(cx.small())
            .text_color(cx.quiet())
            .truncate()
            .child(text)
    }

    /// What's there without a panel.
    fn nothing(&self, current: Option<&PanelName>, cx: &mut Context<Self>) -> Div {
        let others = self.others(cx);
        let text: SharedString = match (current, others.is_empty()) {
            _ if self.obstacle.is_some() => self.obstacle.clone().unwrap_or_default(),
            // Another device may be away. The window says that already.
            _ if !self.extensions.read(cx).has_arrived() => SharedString::default(),
            (Some(_), _) => "This shows something once the session has started.".into(),
            (None, false) => "Panels that you can open here:".into(),
            (None, true) => {
                "Extensions can show something here, such as a todo list or what your agents have \
                 cost. Ask an agent to make one."
                    .into()
            }
        };
        let is_choice = current.is_none() && self.obstacle.is_none();
        let others = others.into_iter().filter(|_| is_choice);
        let others = others.enumerate().map(|(index, (name, title))| {
            let label = format!("{title}  ({})", name.extension);
            Button::new(("open-panel", index))
                .outline()
                .small()
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| this.open(name.clone(), cx)))
        });
        let others: Vec<_> = others.collect();
        div()
            .p(cx.space(0.9))
            .flex()
            .flex_col()
            .items_start()
            .gap(cx.space(0.5))
            .text_size(cx.small())
            .text_color(cx.quiet())
            .child(text)
            .children(others)
    }
}

impl Render for Area {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.current(cx);
        let head = self.head(current.as_ref(), cx);
        let panel = self.panel(cx);
        let nothing = panel.is_none().then(|| self.nothing(current.as_ref(), cx));
        let extension = current.filter(|_| panel.is_some()).and_then(|name| {
            let extensions = self.extensions.read(cx);
            Some(Self::foot(extensions.get(&name.extension)?, cx))
        });
        div()
            .id("panels")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &Leave, _, cx| cx.emit(Event::Leave)))
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .child(head)
            .child(div().flex_1().min_h_0().children(panel).children(nothing))
            .children(extension)
    }
}

#[cfg(test)]
mod tests;
