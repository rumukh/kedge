//! The window: the list of sessions on the left, and the one that the user works in.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use ahp_types::common::Uri;
use futures_util::stream::{self, StreamExt as _};
use gpui_kit::{
    AnyView, App, AppContext as _, Bounds, ClipboardItem, Context, Entity, FocusHandle,
    InteractiveElement, ScrollHandle, SharedString, Subscription, Task, Window, WindowBounds,
    component::{WindowExt as _, button::ButtonVariant, notification::Notification},
};
use sepulkit_link::client::Failure;
use sepulkit_transcript::safe;

use super::{
    automations::AutomationsPage,
    commands,
    devices::DevicesPage,
    files::{is_choosing, open_folder},
    first_run::FirstRun,
    hosts::{Changed, Hosts, Show},
    icon::Icon,
    latest::Updated,
    list::{List, Unsent, Wanted},
    look::apply,
    next::Here,
    pane::{self, Pane},
    preferences::Preferences,
    rest, sound,
    sources::{self, EnterKey},
    system::Painter,
};
use crate::{
    change::{self, Notable},
    folder::Workplace,
    host::{self, News},
    key::{HostId, SessionKey},
    link::Link,
    sessions::{CHAT, Moment},
    settings::Settings,
    several::{self, Fate},
    store::{self, Late, Loaded, Saved, State, Store},
};

pub mod alerts;
mod chats;
mod extensions;
mod look;
mod palette;
mod picker;
mod seen;
mod session;
mod themes;
mod viewer;

pub use extensions::be_careful;
pub use themes::offered;

const NARROWEST_LIST: f32 = 200.0;
const WIDEST_LIST: f32 = 520.0;

/// So many sessions stay as they are, so that going back to them takes no time.
const KEPT: usize = 12;

/// How long to wait before saving what the window looks like. It may change again soon.
const SAVE_AFTER: Duration = Duration::from_millis(500);

/// Looking for new sessions of other programs isn't free, so not every click may do it.
const LOOK_AGAIN: Duration = Duration::from_secs(10);

/// So many sessions change at the same time. Their host has to open each of them for that.
const AT_ONCE: usize = 8;

/// Waits for all of them, a few at a time. One reason is enough if something doesn't work.
async fn all_of<F: Future<Output = Result<(), Failure>>>(all: Vec<F>) -> Result<(), Failure> {
    let mut done = stream::iter(all).buffer_unordered(AT_ONCE);
    let mut result = Ok(());
    while let Some(one) = done.next().await {
        result = result.and(one);
    }
    result
}

/// The notice that says why something can't be done.
struct Refused;

pub struct Frame {
    hosts: Entity<Hosts>,
    list: Entity<List>,
    /// The sessions that were open lately. The first one is on the screen, unless
    /// [`Self::is_empty`].
    panes: Vec<Entity<Pane>>,
    is_empty: bool,
    /// Drafts for sessions that nobody has opened since the app was started.
    drafts: Vec<Saved>,
    /// What survives the end of the app.
    state: State,
    saving: Option<Task<()>>,
    /// The user is changing the width of this.
    dragging: Option<Drag>,
    /// The user has got hold of the window, so the next move is one of the window. Windows and
    /// macOS see to that themselves.
    is_taken: bool,
    extending: extensions::Extending,
    /// The user wants to see this one as new again, so it stays like that until another one is on
    /// the screen.
    stays_new: Option<SessionKey>,
    presence: seen::Presence,
    /// When the host was asked for new sessions of other programs.
    looked: Instant,
    painter: Option<Painter>,
    alerts: Vec<alerts::Alert>,
    /// What has just happened in the sessions, the oldest first.
    moments: VecDeque<(SessionKey, Moment)>,
    /// On the page without a session.
    first_run: Entity<FirstRun>,
    /// For that page.
    scroll: ScrollHandle,
    picker: Option<picker::Picker>,
    viewer: Option<viewer::Open>,
    renaming: Option<session::Renaming>,
    /// It's finding out what the user has to know before something is deleted.
    asking: Option<Task<()>>,
    /// Why nothing gets to the disk.
    not_saved: Option<String>,
    /// It's taking the place of another window, and nobody sees it yet.
    is_coming: bool,
    /// The window of the next version is just taking the place of this one.
    is_leaving: bool,
    /// What Windows calls this window.
    title: SharedString,
    /// Something above everything else, for measurements.
    overlay: Option<AnyView>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Drag {
    List,
    Panels,
}

impl Frame {
    pub fn new(hosts: Entity<Hosts>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        rest::watch(window);
        let list = cx.new(|cx| List::new(hosts.clone(), window, cx));
        let extending = extensions::Extending::new(&hosts, window, cx);
        let first_run = cx.new(|cx| FirstRun::new(hosts.clone(), HostId::here(), cx));
        let focus = cx.focus_handle();
        let subscriptions = vec![
            cx.subscribe_in(&hosts, window, |this, _, changed, window, cx| {
                this.host_changed(changed, window, cx);
            }),
            cx.subscribe_in(&hosts, window, |this, _, Show(key), window, cx| {
                window.close_all_dialogs(cx);
                this.open(key.clone(), window, cx);
            }),
            cx.subscribe_in(&hosts, window, |this, _, updated, window, cx| {
                this.tell_updated(updated, window, cx);
            }),
            cx.subscribe_in(&list, window, |this, _, wanted, window, cx| {
                this.carry_out(wanted, window, cx);
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                this.state.window = place_of(window).or(this.state.window);
                this.save_soon(cx);
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                this.mark_seen(window, cx);
                if window.is_window_active() {
                    this.look_elsewhere(cx);
                    this.take_back(|_| true, cx);
                }
                cx.notify();
            }),
            // Windows may change between light and dark in the evening.
            cx.observe_window_appearance(window, |_, window, cx| {
                let settings = cx.global::<Settings>().clone();
                apply(&settings, window.appearance(), cx);
            }),
            cx.observe_keystrokes(|this, _, window, cx| {
                this.paint_soon();
                this.touched(window, cx);
            }),
            // Whatever changes the title also asks for a new picture. But nobody draws a minimized
            // window, and the taskbar shows its title all the same.
            cx.observe_in(&cx.entity(), window, |this, _, window, cx| {
                this.tell_title(window, cx);
            }),
            // What had it isn't there any more.
            cx.on_focus_lost(window, |this, window, cx| this.find_focus(window, cx)),
            // The kit draws its short notices outside of this. They go away by themselves, so the
            // Tab key shouldn't lead there. None of the window's keys would work from there.
            cx.on_focus_out(&focus, window, |this, _, window, cx| {
                if !this.focus.contains_focused(window, cx) {
                    this.find_focus(window, cx);
                }
            }),
        ];
        let frame = Self {
            hosts,
            list,
            panes: Vec::new(),
            is_empty: true,
            drafts: Vec::new(),
            state: State::default(),
            saving: None,
            dragging: None,
            is_taken: false,
            extending,
            stays_new: None,
            presence: seen::Presence::default(),
            looked: Instant::now(),
            painter: Painter::of(window),
            alerts: Vec::new(),
            moments: VecDeque::new(),
            first_run,
            scroll: ScrollHandle::new(),
            picker: None,
            viewer: None,
            renaming: None,
            asking: None,
            not_saved: None,
            is_coming: false,
            is_leaving: false,
            title: "Sepulkit".into(),
            overlay: None,
            focus,
            _subscriptions: subscriptions,
        };
        frame.look_again_later(cx);
        Self::listen_in_dialogs(window, cx);
        Self::listen_to_alerts(window, cx);
        Self::watch_the_disk(cx);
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

    pub fn set_overlay(&mut self, overlay: AnyView, cx: &mut Context<Self>) {
        self.overlay = Some(overlay);
        cx.notify();
    }

    /// Why nothing gets to the disk at the moment.
    pub fn not_saved(&self) -> Option<&str> {
        self.not_saved.as_deref()
    }

    fn watch_the_disk(cx: &mut Context<Self>) {
        // Pictures have none.
        let Some(store) = cx.try_global::<Store>() else {
            return;
        };
        let mut problem = store.problem();
        cx.spawn(async move |this, cx| {
            while problem.changed().await.is_ok() {
                let now = problem.borrow_and_update().clone();
                let shown = this.update(cx, |this, cx| {
                    this.not_saved = now;
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// For whoever looks for it among other windows.
    fn tell_title(&mut self, window: &mut Window, cx: &Context<Self>) {
        let title = self.pane().and_then(|pane| pane.read(cx).title(cx));
        let title: SharedString = match title {
            Some(title) => format!("{title} – Sepulkit").into(),
            None => "Sepulkit".into(),
        };
        if self.title != title {
            window.set_window_title(&title);
            self.title = title;
        }
    }

    pub fn paint_soon(&self) {
        rest::wake();
        if let Some(painter) = &self.painter {
            painter.paint_soon();
        }
    }

    /// What there's to say about the connection depends on how long it has been like that.
    fn look_again_later(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(host::PATIENCE).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn host_changed(&mut self, changed: &Changed, window: &mut Window, cx: &mut Context<Self>) {
        self.paint_soon();
        match &changed.news {
            News::Connection => {
                self.look_again_later(cx);
                cx.notify();
            }
            News::About => {
                self.tell_versions(window, cx);
                let mut hosts = self.hosts.read(cx).iter();
                let is_waiting = hosts.any(|host| host.waiting.is_some());
                drop(hosts);
                if is_waiting {
                    self.look_again_later(cx);
                }
                cx.notify();
            }
            News::Device => {
                self.tell_session(window, cx);
                cx.notify();
            }
            News::List => {
                self.mark_seen(window, cx);
                self.start_first(window, cx);
                cx.notify();
            }
            News::Session(session) => {
                self.learn_skills(&changed.host, session, cx);
                cx.notify();
            }
            News::Moment(session, moment) => {
                let key = SessionKey::new(&changed.host, session);
                self.heard_of(key, *moment, window, cx);
            }
            _ => {}
        }
    }

    /// Remembers which skills there are in a folder, for the next session in it.
    fn learn_skills(&mut self, id: &HostId, session: &str, cx: &mut Context<Self>) {
        let host = self.hosts.read(cx).get(id);
        let entry = host.sessions.get(session);
        let folder = entry.and_then(|entry| entry.folder.clone());
        let skills = host.session(session).map(host::skills);
        if let (Some(folder), Some(skills)) = (folder, skills)
            && self.state.skills_in(id, &folder) != skills
        {
            self.state.learn_skills(id, &folder, &skills);
            self.save_soon(cx);
        }
    }

    /// Whoever has no session yet needs one first. Its page comes by itself, so it doesn't take the
    /// keys away from somebody who's already somewhere else, such as in a dialog.
    fn start_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sessions = &self.hosts.read(cx).here().sessions;
        if !self.is_empty || !sessions.is_complete || sessions.iter().next().is_some() {
            return;
        }
        let is_elsewhere = window.focused(cx).is_some_and(|it| it != self.focus);
        self.start_quietly(&HostId::here(), None, window, cx);
        if !is_elsewhere {
            self.focus_pane(window, cx);
        }
    }

    /// The user may have worked in another program in the meantime.
    fn look_elsewhere(&mut self, cx: &mut Context<Self>) {
        if self.looked.elapsed() < LOOK_AGAIN {
            return;
        }
        self.looked = Instant::now();
        let hosts = self.hosts.read(cx);
        // Those that aren't there would do it once for every time that the user was here.
        let hosts = hosts.iter().filter(|host| host.is_connected());
        for host in hosts.filter(|host| host.can_change()) {
            let link = host.link.clone();
            let look = async move {
                if let Err(problem) = link.look_for_sessions().await {
                    tracing::warn!("can't look for sessions of other programs: {problem}");
                }
            };
            cx.background_spawn(look).detach();
        }
    }

    fn carry_out(&mut self, wanted: &Wanted, window: &mut Window, cx: &mut Context<Self>) {
        let changes = match wanted {
            Wanted::Rename(key) => std::slice::from_ref(key),
            Wanted::Archive(keys, _) | Wanted::MarkRead(keys, _) | Wanted::Ask(_, keys) => keys,
            Wanted::Open(_)
            | Wanted::OpenAt(..)
            | Wanted::Start(..)
            | Wanted::Leave
            | Wanted::Look => &[],
        };
        if changes.iter().any(|key| self.is_refused(key, window, cx)) {
            return;
        }
        match wanted {
            Wanted::Open(key) => {
                self.open(key.clone(), window, cx);
                self.list
                    .update(cx, |list, cx| list.take_keys_back(window, cx));
            }
            Wanted::OpenAt(key, chat, mention) => {
                self.open_chat(key.clone(), chat.clone(), window, cx);
                let mention = mention.clone();
                self.with_pane(cx, |pane, cx| pane.go_to_mention(mention, window, cx));
            }
            Wanted::Start(host, place) => self.start(host, place.clone(), window, cx),
            Wanted::Leave => self.focus_pane(window, cx),
            Wanted::Look => self.save_soon(cx),
            Wanted::Rename(key) => {
                self.open(key.clone(), window, cx);
                self.rename(window, cx);
            }
            Wanted::Archive(keys, is_archived) => self.archive_all(keys, *is_archived, window, cx),
            Wanted::MarkRead(keys, is_read) => {
                let is_read = *is_read;
                self.stays_new = keys.first().filter(|_| !is_read).cloned();
                let mark = move |link: Link, session: Uri| async move {
                    link.mark_read(&session, is_read).await
                };
                self.try_with_each(keys, mark, window, cx);
            }
            Wanted::Ask(fate, keys) => self.ask(*fate, keys.clone(), window, cx),
        }
    }

    fn archive_all(
        &self,
        keys: &[SessionKey],
        is_archived: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let archive = move |link: Link, session: Uri| async move {
            link.archive(&session, is_archived).await
        };
        self.try_with_each(keys, archive, window, cx);
    }

    /// Says why, if nothing can be changed about this session at the moment.
    fn is_refused(&self, key: &SessionKey, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // One that only exists here can always go.
        let mut panes = self.panes.iter().map(|pane| pane.read(cx));
        if panes.any(|pane| pane.key == *key && !pane.may_exist()) {
            return false;
        }
        let host = self.hosts.read(cx).get(&key.host);
        let Some(refusal) = host.refusal(Instant::now()) else {
            return false;
        };
        // Whoever tries it again needs only one.
        window.push_notification(Notification::warning(refusal).id::<Refused>(), cx);
        true
    }

    fn link_to(&self, key: &SessionKey, cx: &Context<Self>) -> (Link, Uri) {
        let host = self.hosts.read(cx).get(&key.host);
        (host.link.clone(), key.session.clone())
    }

    /// Does the same with each of these sessions. If that doesn't work, one reason is enough.
    fn try_with_each<F>(
        &self,
        keys: &[SessionKey],
        work: impl Fn(Link, Uri) -> F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: Future<Output = Result<(), Failure>> + Send + 'static,
    {
        let all = keys.iter().map(|key| {
            let (link, session) = self.link_to(key, cx);
            work(link, session)
        });
        Self::try_to(all_of(all.collect()), window, cx);
    }

    /// Does something with a host, and shows the reason if it doesn't work.
    fn try_to<F>(work: F, window: &mut Window, cx: &mut Context<Self>)
    where
        F: Future<Output = Result<(), Failure>> + Send + 'static,
    {
        let done = cx.background_spawn(work);
        cx.spawn_in(window, async move |_, cx| {
            if let Err(problem) = done.await {
                let _ = cx.update(|window, cx| {
                    window.push_notification(Notification::error(problem.to_string()), cx);
                });
            }
        })
        .detach();
    }

    fn focus_pane(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.pane() {
            Some(pane) => pane.clone().update(cx, |pane, cx| pane.focus(window, cx)),
            None => window.focus(&self.focus, cx),
        }
    }
}

/// Sessions come and go.
impl Frame {
    /// Shows a session as the user has left it.
    pub fn open(&mut self, key: SessionKey, window: &mut Window, cx: &mut Context<Self>) {
        let mut panes = self.panes.iter().map(|pane| pane.read(cx));
        let known = panes.find(|pane| pane.key == key);
        let chat = known.map_or_else(|| key.chat(), |pane| pane.chat.clone());
        self.open_chat(key, chat, window, cx);
    }

    /// Shows a chat of a session, and gets it from its host if it isn't there yet.
    pub fn open_chat(
        &mut self,
        key: SessionKey,
        chat: Uri,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let known = self.panes.iter().position(|pane| {
            let pane = pane.read(cx);
            pane.key == key && pane.chat == chat
        });
        let pane = match known {
            Some(index) => self.panes.remove(index),
            None => {
                let saved = self.take_draft(&key, &chat);
                self.make(key, chat, saved, window, cx)
            }
        };
        // If there's a list, it was about the one before.
        self.picker = None;
        self.show(pane, window, cx);
        self.focus_pane(window, cx);
    }

    /// Shows the page for a new session. An older one that nobody has written anything in goes
    /// away.
    pub fn start(
        &mut self,
        host: &HostId,
        place: Option<Workplace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_quietly(host, place, window, cx);
        self.focus_pane(window, cx);
    }

    /// The same without a folder. If the user is asked for one at the moment, this is the answer.
    fn start_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.pane().cloned();
        let is_one = pane.is_some_and(|pane| pane.update(cx, |pane, cx| pane.become_chat(cx)));
        if !is_one {
            self.start(&HostId::here(), Some(Workplace::Chat), window, cx);
        }
    }

    /// The same, but the keys go on to where they went before.
    fn start_quietly(
        &mut self,
        host: &HostId,
        place: Option<Workplace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.panes.retain(|pane| {
            let pane = pane.read(cx);
            !(pane.is_new() && pane.is_blank(cx))
        });
        let key = SessionKey::fresh(host);
        let hosts = self.hosts.clone();
        let pane = cx.new(|cx| Pane::start(hosts, key, place, window, cx));
        self.follow(&pane, window, cx);
        self.tell_known_skills(&pane, cx);
        self.show(pane, window, cx);
    }

    /// An agent sets up new automations: the one that the user is with, or a new one if they can't tell
    /// that one anything.
    fn begin_automation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.pane().map(|pane| pane.read(cx));
        if !pane.is_some_and(|pane| pane.can_tell(cx)) {
            self.start_quietly(&HostId::here(), None, window, cx);
        }
        self.with_pane(cx, |pane, cx| {
            pane.begin_automation(cx);
            // That's where it says what to write, also if there's no folder yet.
            pane.focus_editor(window, cx);
        });
    }

    /// Shows the page for a new session on another device. If it's there already, it goes on to the
    /// next device.
    fn start_there(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        let hosts = self.hosts.read(cx);
        let places = hosts.places();
        let places: Vec<_> = places
            .map(|host| (host.id.clone(), host.is_there(now)))
            .collect();
        if places.len() < 2 {
            return self.show_devices(window, cx);
        }
        let pane = self.pane().cloned();
        let current = pane.as_ref().map(|pane| pane.read(cx).key.host.clone());
        let is_current = |id: &HostId| Some(id) == current.as_ref();
        if let Some(pane) = pane.filter(|pane| pane.read(cx).can_move(cx)) {
            let place = places.iter().position(|(id, _)| is_current(id));
            let next = place.map_or(0, |place| place + 1) % places.len();
            let next = places[next].0.clone();
            return pane.update(cx, |pane, cx| pane.move_to(&next, window, cx));
        }
        // The one that the user works on at the moment comes first, and then one that's there.
        let others = places.iter().filter(|(id, _)| !id.is_here());
        let other = others.min_by_key(|(id, is_there)| (!is_current(id), !is_there));
        if let Some((host, _)) = other {
            self.start(host, None, window, cx);
        }
    }

    /// A pane that nobody sees yet, with what the user was writing in it.
    fn make(
        &mut self,
        key: SessionKey,
        chat: Uri,
        saved: Option<Saved>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Pane> {
        self.hosts.update(cx, |hosts, cx| hosts.meet(&key.host, cx));
        let hosts = self.hosts.clone();
        let start = saved.as_ref().and_then(|saved| saved.start.clone());
        let place = self.state.place_in(&key, &chat);
        let pane = cx.new(|cx| {
            let mut pane = match start {
                Some(start) => Pane::start(hosts, key, start.place(), window, cx),
                None => Pane::open(hosts, key, chat, window, cx),
            };
            pane.go_to(place, cx);
            pane
        });
        self.follow(&pane, window, cx);
        self.tell_known_skills(&pane, cx);
        if let Some(saved) = saved {
            pane.update(cx, |pane, cx| pane.restore(saved, cx));
        }
        pane
    }

    fn take_draft(&mut self, key: &SessionKey, chat: &Uri) -> Option<Saved> {
        let mut drafts = self.drafts.iter();
        let found = drafts.position(|saved| saved.belongs_to(key, chat))?;
        Some(self.drafts.swap_remove(found))
    }

    fn known_pane(&self, key: &SessionKey, chat: &str, cx: &App) -> Option<&Entity<Pane>> {
        self.panes.iter().find(|pane| {
            let pane = pane.read(cx);
            pane.key == *key && pane.chat == chat
        })
    }

    /// Both end with the pane.
    fn follow(&mut self, pane: &Entity<Pane>, window: &mut Window, cx: &mut Context<Self>) {
        self.extend(pane, window, cx);
        cx.subscribe_in(pane, window, |this, pane, event, window, cx| {
            match event {
                pane::Event::Scrolled => this.remember_place(pane, cx),
                pane::Event::Run(order, prompt) => {
                    return this.run(order.clone(), pane, *prompt, window, cx);
                }
                pane::Event::Look(look) => return this.look(look.clone(), pane, window, cx),
                pane::Event::Changed | pane::Event::Started => {
                    this.tell_current(cx);
                    this.tell_unsent(cx);
                    this.tell_known_skills(pane, cx);
                    this.extend(pane, window, cx);
                    this.tell_session(window, cx);
                }
                pane::Event::NeverThere => pane.update(cx, |pane, cx| pane.start_over(window, cx)),
            }
            this.save_soon(cx);
            cx.notify();
        })
        .detach();
        cx.observe(pane, |this, _, cx| {
            this.paint_soon();
            cx.notify();
        })
        .detach();
    }

    /// A session that doesn't exist yet can't know which skills it will have.
    fn tell_known_skills(&self, pane: &Entity<Pane>, cx: &mut Context<Self>) {
        let folder = pane.read(cx).folder(cx).filter(|_| pane.read(cx).is_new());
        if let Some(folder) = folder {
            let host = &pane.read(cx).key.host;
            let skills = self.state.skills_in(host, &folder).to_vec();
            pane.update(cx, |pane, cx| pane.set_known_skills(skills, cx));
        }
    }

    fn remember_place(&mut self, pane: &Entity<Pane>, cx: &Context<Self>) {
        let pane = pane.read(cx);
        if let Some(place) = pane.place(cx) {
            self.state.remember_place(&pane.key, &pane.chat, place);
        }
    }

    fn show(&mut self, pane: Entity<Pane>, window: &mut Window, cx: &mut Context<Self>) {
        let key = pane.read(cx).key.clone();
        self.take_viewer(window, cx);
        self.end_renaming(true, cx);
        self.with_pane(cx, Pane::end_automation);
        self.panes.insert(0, pane);
        self.is_empty = false;
        if self.stays_new.as_ref() != Some(&key) {
            self.stays_new = None;
        }
        let transcript = self.pane().and_then(|pane| pane.read(cx).transcript());
        let transcript = transcript.map(Entity::entity_id);
        sound::only_in(transcript, cx);
        self.tell_current(cx);
        self.with_pane(cx, Pane::try_again);
        self.tell_unsent(cx);
        self.tell_session(window, cx);
        self.close_old(cx);
        self.mark_seen(window, cx);
        self.save_soon(cx);
        cx.notify();
    }

    /// A new session can move to another device, and then its key is another one.
    fn tell_current(&self, cx: &mut Context<Self>) {
        let key = self.pane().map(|pane| pane.read(cx).key.clone());
        self.list.update(cx, |list, cx| list.set_current(key, cx));
    }

    /// Lets go of sessions that nobody has looked at for a while, and of those that need a lot of memory.
    fn close_old(&mut self, cx: &mut Context<Self>) {
        loop {
            let are_too_many = self.panes.len() > KEPT;
            let others = self.panes.get(1..).unwrap_or_default();
            let last = others.iter().rposition(|pane| {
                let pane = pane.read(cx);
                pane.can_close(cx) && (are_too_many || pane.is_overlong(cx))
            });
            let Some(index) = last else {
                return;
            };
            let pane = self.panes.remove(index + 1);
            let (key, chat) = {
                let pane = pane.read(cx);
                (pane.key.clone(), pane.chat.clone())
            };
            let is_last = self.panes.iter().all(|pane| pane.read(cx).key != key);
            self.hosts.update(cx, |hosts, _| {
                let host = hosts.get_mut(&key.host);
                host.close(&chat);
                if is_last {
                    host.close(&key.session);
                }
            });
        }
    }

    /// The list also shows sessions that don't exist yet, once there's something in them.
    fn tell_unsent(&self, cx: &mut Context<Self>) {
        let unsent = self.panes.iter().filter_map(|pane| {
            let pane = pane.read(cx);
            let is_shown = pane.is_new() && !pane.is_blank(cx);
            let project = || match pane.is_new_chat(cx) {
                true => Some(CHAT.to_owned()),
                false => pane.folder(cx).map(|folder| folder.name().to_owned()),
            };
            is_shown.then(|| Unsent {
                key: pane.key.clone(),
                title: pane.title(cx).unwrap_or_default(),
                project: project().unwrap_or_default().into(),
            })
        });
        let mut unsent: Vec<Unsent> = unsent.collect();
        // The order of the panes changes with every click, but the list should be still.
        unsent.sort_by(|a, b| b.key.cmp(&a.key));
        self.list.update(cx, |list, cx| list.set_unsent(unsent, cx));
    }
}

/// What survives the end of the app.
impl Frame {
    /// Shows everything as it was before, but not yet what the user was writing. This can happen
    /// again when there's something newer.
    pub fn prepare(&mut self, loaded: &Loaded, window: &mut Window, cx: &mut Context<Self>) {
        self.is_coming = true;
        self.take_state(loaded.state.clone(), window, cx);
        if let Some((key, chat)) = loaded.shown() {
            let place = self.state.place_in(&key, &chat);
            if let Some(pane) = self.known_pane(&key, &chat, cx).cloned() {
                pane.update(cx, |pane, cx| pane.go_to(place, cx));
            }
            self.open_chat(key, chat, window, cx);
        }
    }

    fn take_state(&mut self, state: State, window: &mut Window, cx: &mut Context<Self>) {
        let list = state.list.clone();
        self.state = state;
        self.restore_panels(window, cx);
        self.list.update(cx, |it, _| {
            it.wish.by = list.by;
            it.wish.closed = list.closed.into_iter().collect();
            it.wish.open = list.open.into_iter().collect();
        });
    }

    /// Shows everything as it was before.
    pub fn restore(&mut self, loaded: Loaded, window: &mut Window, cx: &mut Context<Self>) {
        self.take_state(loaded.state, window, cx);
        self.begin_probation(loaded.crashes, cx);
        for saved in loaded.drafts {
            if let Some(pane) = self.known_pane(&saved.session, &saved.chat, cx).cloned() {
                pane.update(cx, |pane, cx| pane.restore(saved, cx));
                continue;
            }
            // A session that doesn't exist yet is only here, and prompts have to go out.
            let has_prompts = !saved.draft.sent().is_empty() || !saved.outbox.is_empty();
            let is_urgent = saved.start.is_some() || has_prompts;
            if !is_urgent {
                self.drafts.push(saved);
                continue;
            }
            let (key, chat) = (saved.session.clone(), saved.chat.clone());
            let pane = self.make(key, chat, Some(saved), window, cx);
            self.panes.push(pane);
        }
        let shown = self.state.shown.clone().map(|(key, chat)| {
            // Just before the end, this page may have moved to another device.
            let mut panes = self.panes.iter().map(|pane| pane.read(cx));
            let moved = panes.find(|pane| pane.is_new() && pane.key.session == key.session);
            moved.map_or((key, chat), |pane| (pane.key.clone(), pane.chat.clone()))
        });
        match shown {
            Some((key, chat)) => {
                let was_new = self.state.shown_is_new;
                self.open_chat(key, chat, window, cx);
                self.with_pane(cx, |pane, _| {
                    if was_new {
                        pane.doubt();
                    }
                });
            }
            None => {
                window.focus(&self.focus, cx);
                // The host may have been faster than the window.
                self.start_first(window, cx);
            }
        }
        self.tell_unsent(cx);
        self.is_coming = false;
        // The window may just be opening, and can't show anything above the rest yet.
        cx.defer_in(window, |this, window, cx| this.tell_versions(window, cx));
    }

    fn save_soon(&mut self, cx: &mut Context<Self>) {
        if self.saving.is_some() {
            return;
        }
        self.saving = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_AFTER).await;
            let _ = this.update(cx, |this, cx| this.save(cx));
        }));
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        self.saving = None;
        let wish = &self.list.read(cx).wish;
        let mut closed: Vec<String> = wish.closed.iter().cloned().collect();
        closed.sort();
        let hosts = self.hosts.read(cx);
        let may_exist = |key: &&SessionKey| {
            let host = hosts.get(&key.host);
            let sessions = &host.sessions;
            host.id == key.host && (!sessions.is_complete || sessions.get(&key.session).is_some())
        };
        let mut open: Vec<SessionKey> = wish.open.iter().filter(may_exist).cloned().collect();
        open.sort();
        self.state.list.by = wish.by;
        (self.state.list.closed, self.state.list.open) = (closed, open);
        let area = self.area().read(cx);
        (self.state.panels.tabs, self.state.panels.texts) = (area.tabs().clone(), area.texts(cx));
        let pane = self.pane().map(|pane| pane.read(cx));
        let pane = pane.filter(|pane| !pane.is_new() || !pane.is_blank(cx));
        self.state.shown_is_new = pane.is_some_and(Pane::is_new);
        self.state.shown = pane.map(|pane| (pane.key.clone(), pane.chat.clone()));
        if let Some(store) = cx.try_global::<Store>() {
            store.save_state(self.state.clone());
        }
    }

    /// Saves everything now. The [`Store`] still has to write it.
    pub fn save_all(&mut self, cx: &mut Context<Self>) {
        for pane in &self.panes {
            pane.update(cx, |pane, cx| pane.save(cx));
        }
        self.save(cx);
    }

    /// Saves everything, and says whether the window can go. If nothing gets to the disk, that's
    /// for the user to decide.
    pub fn is_ready_to_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // It only takes a moment, and nothing could be saved in it.
        if self.is_leaving {
            return false;
        }
        self.save_all(cx);
        let Some(problem) = self.not_saved.clone() else {
            return true;
        };
        window.close_all_dialogs(cx);
        window.open_alert_dialog(cx, move |dialog, _, _| {
            dialog
                .title("Close it without saving?")
                .description(format!(
                    "Sepulkit can't save what you've written. {problem} If you close it now, that will \
                     be gone. Your sessions are safe."
                ))
                .show_cancel(true)
                .cancel_text("Keep it open")
                .ok_text("Close it")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(|_, _, cx| {
                    cx.quit();
                    true
                })
        });
        false
    }
}

/// The change to the window of another version, see [`next`](super::next).
impl Frame {
    /// Whether the session on the screen is there, or nothing more is going to come.
    pub fn is_settled(&self, cx: &App) -> bool {
        match self.pane() {
            Some(pane) => pane.read(cx).is_settled(cx),
            None => self.hosts.read(cx).here().sessions.is_complete,
        }
    }

    /// Whether something would be lost if the window changed now: an image that's still loading, what
    /// the user is just choosing, or how it goes with another device that has just got the code.
    pub fn is_busy(&self, cx: &App) -> bool {
        let mut panes = self.panes.iter();
        is_choosing(cx)
            || self.hosts.read(cx).is_pairing()
            || panes.any(|pane| pane.read(cx).editor.read(cx).is_busy())
    }

    /// Whether the user is in the middle of something that the next window wouldn't know about.
    pub fn is_in_use(&self, window: &mut Window, cx: &mut App) -> bool {
        let mut panes = self.panes.iter();
        self.dragging.is_some()
            || self.picker.is_some()
            || self.viewer.is_some()
            || self.renaming.is_some()
            || sound::is_on(cx)
            || window.has_active_dialog(cx)
            || self.pane().is_some_and(|pane| pane.read(cx).is_finding())
            // The next window couldn't say how a command has ended, or a click in a panel.
            || panes.any(|pane| pane.read(cx).runs_command())
            || self.area().read(cx).is_waiting(cx)
    }

    /// What the user is doing right now. From here on, the next window goes on with it, and this one
    /// sends nothing more. [`Self::set_leaving`] takes that back.
    pub fn hand_over(&mut self, cx: &mut Context<Self>) -> Late {
        for pane in &self.panes {
            pane.update(cx, |pane, cx| pane.set_leaving(true, cx));
        }
        let panes = self.panes.iter();
        let shown = self.pane().map(|pane| pane.read(cx));
        Late {
            drafts: panes.filter_map(|pane| pane.read(cx).saved(cx)).collect(),
            shown: shown.map(|pane| (pane.key.clone(), pane.chat.clone())),
            texts: self.area().read(cx).texts(cx),
        }
    }

    /// A new version is there, or it hasn't worked.
    fn tell_versions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_coming || self.is_leaving {
            return;
        }
        let hosts = self.hosts.clone();
        let Some(about) = &hosts.read(cx).here().about else {
            return;
        };
        // Elsewhere, no other window comes and says it.
        let own = cx.try_global::<Here>().filter(|_| cfg!(windows));
        let own = own.map(|here| here.versioned.own.name.clone());
        let before = self.state.heard.clone();
        let news = change::news(about, own.as_deref(), &mut self.state.heard);
        if self.state.heard != before {
            self.save_soon(cx);
        }
        for notable in news {
            let notification = match notable {
                Notable::New(about) => Notification::new()
                    .icon(Icon::Sepulka.in_button())
                    .title("Sepulkit has changed")
                    .message(about),
                Notable::Failed(problem) => Notification::error(problem)
                    .title("The other version doesn't work")
                    .autohide(false),
            };
            window.push_notification(notification, cx);
        }
    }

    /// The same for another device that the user has updated from here.
    fn tell_updated(&self, updated: &Updated, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.hosts.read(cx).get(&updated.host);
        let Some(name) = host.place() else { return };
        let notification = match &updated.problem {
            Some(problem) => Notification::error(problem.clone())
                .title(format!("Sepulkit on {name} hasn't changed"))
                .autohide(false),
            None => {
                let running = host.about.as_ref().and_then(|about| about.running.as_ref());
                let about = running.map(|running| match &running.about {
                    Some(about) => safe::line(about),
                    None => format!("It's the version {} now.", safe::line(&running.name)),
                });
                Notification::new()
                    .icon(Icon::Sepulka.in_button())
                    .title(format!("Sepulkit on {name} has changed"))
                    .message(about.unwrap_or_default())
            }
        };
        window.push_notification(notification, cx);
    }

    /// Until this is over, the window doesn't close.
    pub fn set_leaving(&mut self, is_leaving: bool, cx: &mut Context<Self>) {
        self.is_leaving = is_leaving;
        // Whoever doesn't want the title gives it up with Escape.
        self.end_renaming(true, cx);
        if !is_leaving {
            for pane in &self.panes {
                pane.update(cx, |pane, cx| pane.set_leaving(false, cx));
            }
        }
    }
}

/// Where the window is. `None` while it's in full screen, because that's not where it belongs.
fn place_of(window: &Window) -> Option<store::Place> {
    let (bounds, is_maximized) = match window.window_bounds() {
        WindowBounds::Windowed(bounds) => (bounds, false),
        WindowBounds::Maximized(bounds) => (bounds, true),
        WindowBounds::Fullscreen(_) => return None,
    };
    let Bounds { origin, size } = bounds;
    Some(store::Place {
        x: origin.x.into(),
        y: origin.y.into(),
        width: size.width.into(),
        height: size.height.into(),
        is_maximized,
    })
}

/// What keys do, and the mouse.
impl Frame {
    fn listen<E: InteractiveElement>(element: E, cx: &mut Context<Self>) -> E {
        element
            .on_action(cx.listener(|this, _: &commands::NewSession, window, cx| {
                this.start(&HostId::here(), None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::NewChat, window, cx| {
                this.start_chat(window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &commands::NewSessionThere, window, cx| {
                    this.start_there(window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &commands::ToggleList, _, cx| this.toggle_list(cx)))
            .on_action(cx.listener(|this, _: &commands::TogglePanels, window, cx| {
                this.toggle_panels(window, cx);
            }))
            .on_action(cx.listener(Self::pressed))
            .on_key_up(cx.listener(|this, _, _, _| this.released()))
            .on_action(cx.listener(|this, _: &commands::FindSession, window, cx| {
                this.find_session(window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::Find, window, cx| {
                this.with_pane(cx, |pane, cx| pane.find(window, cx));
            }))
            .on_action(cx.listener(|this, _: &commands::FindNext, window, cx| {
                this.with_pane(cx, |pane, cx| pane.find_next(true, window, cx));
            }))
            .on_action(cx.listener(|this, _: &commands::FindPrevious, window, cx| {
                this.with_pane(cx, |pane, cx| pane.find_next(false, window, cx));
            }))
            .on_action(cx.listener(|this, _: &commands::NextSession, window, cx| {
                let next = this.list.update(cx, |list, cx| list.neighbour(true, cx));
                this.go_to(next, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &commands::PreviousSession, window, cx| {
                    let previous = this.list.update(cx, |list, cx| list.neighbour(false, cx));
                    this.go_to(previous, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &commands::LastSession, window, cx| {
                let last = this.last_session(cx);
                this.go_to(last, window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::NextUrgent, window, cx| {
                let urgent = this.list.update(cx, |list, cx| list.next_urgent(cx));
                this.go_to(urgent, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &commands::SelectSessions, window, cx| {
                    this.state.list.is_open = true;
                    this.list
                        .update(cx, |list, cx| list.select_from_here(window, cx));
                    cx.notify();
                }),
            )
            .on_action(cx.listener(|this, _: &commands::SendLater, _, cx| {
                this.with_pane(cx, |pane, cx| {
                    let when = pane.when_of_enter(cx).other();
                    pane.send_prompt(Some(when), cx);
                });
            }))
            .on_action(cx.listener(|this, _: &commands::Stop, _, cx| {
                this.with_pane(cx, Pane::stop);
            }))
            .on_action(cx.listener(|this, _: &commands::StopBackground, _, cx| {
                this.with_pane(cx, |pane, cx| pane.stop_background(None, cx));
            }))
            .on_action(cx.listener(|this, _: &commands::Allow, window, cx| {
                this.with_pane(cx, |pane, cx| pane.answer(true, window, cx));
            }))
            .on_action(cx.listener(|this, _: &commands::Deny, window, cx| {
                this.with_pane(cx, |pane, cx| pane.answer(false, window, cx));
            }))
            .on_action(cx.listener(|this, _: &commands::AllowAll, window, cx| {
                this.with_pane(cx, |pane, cx| pane.answer_all(window, cx));
            }))
            .on_action(cx.listener(|this, _: &commands::AskAgain, _, cx| {
                this.with_pane(cx, |pane, cx| pane.allow_all(false, cx));
            }))
            .on_action(cx.listener(|this, _: &commands::AddFiles, _, cx| {
                this.with_pane(cx, Pane::browse_files);
            }))
            .on_action(cx.listener(|this, _: &commands::ShowWaiting, window, cx| {
                this.with_pane(cx, |pane, cx| pane.focus_waiting(window, cx));
            }))
            .on_action(cx.listener(|this, _: &commands::SwitchPane, window, cx| {
                this.with_pane(cx, |pane, cx| pane.switch_focus(window, cx));
            }))
            .on_action(cx.listener(|this, _: &commands::ChooseModel, window, cx| {
                this.with_pane(cx, |pane, cx| pane.toggle_models(window, cx));
            }))
            .on_action(cx.listener(|this, _: &commands::ShowCommands, window, cx| {
                this.show_commands(window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::ShowChats, window, cx| {
                this.show_chats(window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::Rename, window, cx| {
                if this.can_change_this(window, cx) {
                    this.rename(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &commands::Delete, window, cx| {
                if this.can_change_this(window, cx)
                    && let Some(pane) = this.pane()
                {
                    let key = pane.read(cx).key.clone();
                    this.ask(Fate::Delete, vec![key], window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &commands::Archive, window, cx| {
                if this.can_change_this(window, cx) {
                    this.archive(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &commands::MarkUnread, window, cx| {
                if this.can_change_this(window, cx) {
                    this.mark_unread(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &commands::OpenFolder, _, cx| this.open_folder(cx)))
            .on_action(cx.listener(|this, _: &commands::MoveSession, window, cx| {
                this.move_session(window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::CopyId, _, cx| this.copy_id(cx)))
            .on_action(cx.listener(|this, _: &commands::OpenSettings, window, cx| {
                if !window.has_active_dialog(cx) {
                    Preferences::open(&this.hosts, this.known_extensions(), window, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &commands::ShowExtensions, window, cx| {
                    this.show_extensions(None, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &commands::ShowAutomations, window, cx| {
                    if !window.has_active_dialog(cx) {
                        AutomationsPage::open(&this.hosts, window, cx);
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &commands::NewAutomation, window, cx| {
                    this.begin_automation(window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &commands::ShowDevices, window, cx| {
                this.show_devices(window, cx);
            }))
            .on_action(cx.listener(|this, wanted: &EnterKey, window, cx| {
                if !window.has_active_dialog(cx) {
                    sources::enter(&this.hosts, wanted, window, cx);
                }
            }))
    }

    /// A dialog is above the frame, and not a part of it. These work there, too.
    fn listen_in_dialogs(window: &Window, cx: &mut Context<Self>) {
        let (window, frame) = (window.window_handle(), cx.weak_entity());
        // The window is busy with the key while it comes here, so it has to wait a moment.
        App::on_action(cx, move |_: &commands::FullScreen, cx| {
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, _| window.toggle_fullscreen());
            });
        });
        App::on_action(cx, move |_: &commands::Quit, cx| {
            let frame = frame.clone();
            cx.defer(move |cx| {
                let quit = |_, window: &mut Window, cx: &mut App| {
                    let is_ready = frame.update(cx, |this, cx| this.is_ready_to_close(window, cx));
                    if is_ready.unwrap_or(true) {
                        cx.quit();
                    }
                };
                let _ = window.update(cx, quit);
            });
        });
    }

    fn show_devices(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !window.has_active_dialog(cx) {
            DevicesPage::open(&self.hosts, window, cx);
        }
    }

    /// Whether something can be done with the session on the screen. If not, it says why.
    fn can_change_this(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let key = self.pane().map(|pane| pane.read(cx).key.clone());
        key.is_some_and(|key| !self.is_refused(&key, window, cx))
    }

    pub fn toggle_list(&mut self, cx: &mut Context<Self>) {
        self.state.list.is_open = !self.state.list.is_open;
        self.save_soon(cx);
        cx.notify();
    }

    fn find_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.list.is_open = true;
        self.list
            .update(cx, |list, cx| list.focus_search(window, cx));
        cx.notify();
    }

    /// The one that the user was looking at before this one.
    fn last_session(&self, cx: &Context<Self>) -> Option<SessionKey> {
        let current = self.pane().map(|pane| &pane.read(cx).key);
        let mut keys = self.panes.iter().map(|pane| &pane.read(cx).key);
        keys.find(|key| Some(*key) != current).cloned()
    }

    fn go_to(&mut self, key: Option<SessionKey>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(key) = key {
            self.open(key, window, cx);
        }
    }

    /// Does something with the session on the screen.
    fn with_pane(&self, cx: &mut Context<Self>, work: impl FnOnce(&mut Pane, &mut Context<Pane>)) {
        if let Some(pane) = self.pane().cloned() {
            pane.update(cx, work);
        }
    }

    fn archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.pane().map(|pane| pane.read(cx).key.clone()) else {
            return;
        };
        let host = self.hosts.read(cx).get(&key.host);
        let Some(entry) = host.sessions.get(&key.session) else {
            return;
        };
        let fate = match entry.is_archived {
            true => Fate::TakeBack,
            false => Fate::Archive,
        };
        if several::has_below(host, &key.session, fate) {
            return self.ask(fate, vec![key], window, cx);
        }
        self.with_pane(cx, |pane, cx| pane.archive(fate == Fate::Archive, cx));
    }

    fn mark_unread(&mut self, cx: &mut Context<Self>) {
        self.stays_new = self.pane().map(|pane| pane.read(cx).key.clone());
        self.with_pane(cx, Pane::mark_unread);
    }

    fn move_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_change_this(window, cx) {
            self.with_pane(cx, |pane, cx| pane.choose_folder(window, cx));
        }
    }

    /// Only for one on this computer.
    fn open_folder(&self, cx: &mut Context<Self>) {
        let Some(pane) = self.pane().map(|pane| pane.read(cx)) else {
            return;
        };
        let folder = pane.folder(cx);
        if let Some(path) = folder.as_ref().and_then(|it| it.here(&pane.key.host)) {
            open_folder(path, cx);
        }
    }

    fn copy_id(&self, cx: &mut Context<Self>) {
        if let Some(pane) = self.pane() {
            let id = pane.read(cx).key.id().to_owned();
            cx.write_to_clipboard(ClipboardItem::new_string(id));
        }
    }

    fn drag_to(&mut self, x: f32, window: &Window, cx: &mut Context<Self>) {
        match self.dragging {
            Some(Drag::List) => {
                self.state.list.width = x.clamp(NARROWEST_LIST, WIDEST_LIST);
                self.save_soon(cx);
                cx.notify();
            }
            Some(Drag::Panels) => self.drag_panels(x, window, cx),
            None => {}
        }
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.dragging.take().is_some() {
            cx.notify();
        }
    }
}
