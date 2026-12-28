//! The window: the list of sessions on the left, and the one that the user works in.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use ahp_types::common::Uri;
use gpui_kit::{
    AnyView, App, AppContext as _, Bounds, ClipboardItem, Context, Entity, FocusHandle,
    InteractiveElement, SharedString, Subscription, Task, Window, WindowBounds,
    component::{WindowExt as _, button::ButtonVariant, notification::Notification},
};
use kedge_link::client::Failure;

use super::{
    change_settings, commands,
    hosts::{Changed, Hosts},
    icon::Icon,
    list::{List, Unsent, Wanted},
    look::apply,
    next::Here,
    notice,
    pane::{self, Pane},
    preferences::Preferences,
    rest,
    system::Painter,
};
use crate::{
    change::{self, Notable},
    host::{self, News},
    key::{HostId, SessionKey},
    link::Link,
    settings::{Settings, TextSize},
    store::{self, Late, Loaded, Saved, State, Store},
    words,
    work::When,
};

pub mod alerts;
mod chats;
mod look;
mod palette;
mod picker;
mod session;

const NARROWEST_LIST: f32 = 200.0;
const WIDEST_LIST: f32 = 520.0;

/// So many sessions stay as they are, so that going back to them takes no time.
const KEPT: usize = 12;

/// How long to wait before saving what the window looks like. It may change again soon.
const SAVE_AFTER: Duration = Duration::from_millis(500);

/// Looking for new sessions of other programs isn't free, so not every click may do it.
const LOOK_AGAIN: Duration = Duration::from_secs(10);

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
    /// The user is changing the width of the list.
    is_dragging: bool,
    /// The user wants to see this one as new again, so it stays like that until another one is on
    /// the screen.
    stays_new: Option<SessionKey>,
    /// When the host was asked for new sessions of other programs.
    looked: Instant,
    painter: Option<Painter>,
    alerts: Vec<alerts::Alert>,
    picker: Option<picker::Picker>,
    renaming: Option<session::Renaming>,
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

impl Frame {
    pub fn new(hosts: Entity<Hosts>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        rest::watch(window);
        let list = cx.new(|cx| List::new(hosts.clone(), window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&hosts, window, |this, _, changed, window, cx| {
                this.host_changed(changed, window, cx);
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
            cx.observe_keystrokes(|this, _, _, _| this.paint_soon()),
            // What had it isn't there any more, and without it, no key would do anything.
            cx.on_focus_lost(window, |this, window, cx| this.focus_pane(window, cx)),
        ];
        let frame = Self {
            hosts,
            list,
            panes: Vec::new(),
            is_empty: true,
            drafts: Vec::new(),
            state: State::default(),
            saving: None,
            is_dragging: false,
            stays_new: None,
            looked: Instant::now(),
            painter: Painter::of(window),
            alerts: Vec::new(),
            picker: None,
            renaming: None,
            not_saved: None,
            is_coming: false,
            is_leaving: false,
            title: "Kedge".into(),
            overlay: None,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        frame.look_again_later(cx);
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
            Some(title) => format!("{title} – Kedge").into(),
            None => "Kedge".into(),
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
            cx.background_executor().timer(notice::PATIENCE).await;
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
                if self.hosts.read(cx).here().waiting.is_some() {
                    self.look_again_later(cx);
                }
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
    fn learn_skills(&mut self, host: &HostId, session: &str, cx: &mut Context<Self>) {
        let host = self.hosts.read(cx).get(host);
        let entry = host.sessions.get(session);
        let folder = entry.and_then(|entry| entry.folder.clone());
        let skills = host.session(session).map(host::skills);
        if let (Some(folder), Some(skills)) = (folder, skills)
            && self.state.skills_in(&folder) != skills
        {
            self.state.learn_skills(&folder, &skills);
            self.save_soon(cx);
        }
    }

    /// Whoever has no session yet needs one first.
    fn start_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sessions = &self.hosts.read(cx).here().sessions;
        if self.is_empty && sessions.is_complete && sessions.iter().next().is_none() {
            self.start(None, window, cx);
        }
    }

    /// The user looks at the session on the screen. As long as the agent works, there's more to
    /// come.
    fn mark_seen(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(key) = self.pane().map(|pane| pane.read(cx).key.clone()) else {
            return;
        };
        let hosts = self.hosts.read(cx);
        let entry = hosts.entry(&key);
        if entry.is_none_or(|entry| entry.is_read || entry.is_busy())
            || self.stays_new.as_ref() == Some(&key)
            || !window.is_window_active()
        {
            return;
        }
        let link = hosts.get(&key.host).link.clone();
        let session = key.session.clone();
        // The list doesn't wait for the host. Otherwise, what's on the screen would look new for a
        // moment.
        self.hosts.update(cx, |hosts, cx| hosts.mark_read(&key, cx));
        let mark = async move {
            if let Err(problem) = link.mark_read(&session, true).await {
                tracing::warn!("can't mark a session as read: {problem}");
            }
        };
        cx.background_spawn(mark).detach();
    }

    /// The user may have worked in another program in the meantime.
    fn look_elsewhere(&mut self, cx: &mut Context<Self>) {
        if self.looked.elapsed() < LOOK_AGAIN {
            return;
        }
        self.looked = Instant::now();
        for host in self.hosts.read(cx).iter() {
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
        match wanted {
            Wanted::Open(key) => self.open(key.clone(), window, cx),
            Wanted::Start(folder) => self.start(folder.clone(), window, cx),
            Wanted::Leave => self.focus_pane(window, cx),
            Wanted::Look => self.save_soon(cx),
            Wanted::Rename(key) => {
                self.open(key.clone(), window, cx);
                self.rename(window, cx);
            }
            Wanted::Archive(key, is_archived) => {
                let (link, session) = self.link_to(key, cx);
                let is_archived = *is_archived;
                let done = async move { link.archive(&session, is_archived).await };
                Self::try_to(done, window, cx);
            }
            Wanted::MarkRead(key, is_read) => {
                self.stays_new = (!is_read).then_some(key.clone());
                let (link, session) = self.link_to(key, cx);
                let is_read = *is_read;
                let done = async move { link.mark_read(&session, is_read).await };
                Self::try_to(done, window, cx);
            }
            Wanted::Delete(key) => self.ask_to_delete(key.clone(), window, cx),
        }
    }

    fn link_to(&self, key: &SessionKey, cx: &Context<Self>) -> (Link, Uri) {
        let host = self.hosts.read(cx).get(&key.host);
        (host.link.clone(), key.session.clone())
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
        self.show(pane, window, cx);
    }

    /// Shows the page for a new session. An older one that nobody has written anything in goes
    /// away.
    pub fn start(&mut self, folder: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.panes.retain(|pane| {
            let pane = pane.read(cx);
            !(pane.is_new() && pane.is_blank(cx))
        });
        let key = SessionKey::fresh(&HostId::here());
        let hosts = self.hosts.clone();
        let pane = cx.new(|cx| Pane::start(hosts, key, folder, window, cx));
        self.follow(&pane, cx);
        self.tell_known_skills(&pane, cx);
        self.show(pane, window, cx);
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
        let hosts = self.hosts.clone();
        let start = saved.as_ref().and_then(|saved| saved.start.clone());
        let place = self.state.place_in(&key, &chat);
        let pane = cx.new(|cx| {
            let mut pane = match start {
                Some(start) => Pane::start(hosts, key, start.folder, window, cx),
                None => Pane::open(hosts, key, chat, window, cx),
            };
            pane.go_to(place, cx);
            pane
        });
        self.follow(&pane, cx);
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
    fn follow(&mut self, pane: &Entity<Pane>, cx: &mut Context<Self>) {
        cx.subscribe(pane, |this, pane, event, cx| {
            match event {
                pane::Event::Scrolled => this.remember_place(&pane, cx),
                pane::Event::Changed | pane::Event::Started => {
                    this.tell_unsent(cx);
                    this.tell_known_skills(&pane, cx);
                }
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
            let skills = self.state.skills_in(&folder).to_vec();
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
        self.end_renaming(true, cx);
        self.panes.insert(0, pane);
        self.is_empty = false;
        if self.stays_new.as_ref() != Some(&key) {
            self.stays_new = None;
        }
        self.list
            .update(cx, |list, cx| list.set_current(Some(key), cx));
        self.with_pane(cx, Pane::try_again);
        self.tell_unsent(cx);
        self.focus_pane(window, cx);
        self.close_old(cx);
        self.mark_seen(window, cx);
        self.save_soon(cx);
        cx.notify();
    }

    /// Lets go of sessions that nobody has looked at for a while.
    fn close_old(&mut self, cx: &mut Context<Self>) {
        while self.panes.len() > KEPT {
            let is_idle = |pane: &Entity<Pane>| pane.read(cx).can_close(cx);
            let last = self.panes.iter().rposition(is_idle);
            let Some(index) = last.filter(|index| *index > 0) else {
                return;
            };
            let pane = self.panes.remove(index);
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
            let project = || pane.folder(cx).map(|folder| words::folder(&folder));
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
        self.take_state(loaded.state.clone(), cx);
        if let Some((key, chat)) = loaded.shown() {
            let place = self.state.place_in(&key, &chat);
            if let Some(pane) = self.known_pane(&key, &chat, cx).cloned() {
                pane.update(cx, |pane, cx| pane.go_to(place, cx));
            }
            self.open_chat(key, chat, window, cx);
        }
    }

    fn take_state(&mut self, state: State, cx: &mut Context<Self>) {
        let list = state.list.clone();
        self.state = state;
        self.list.update(cx, |it, _| {
            it.wish.by = list.by;
            it.wish.closed = list.closed.into_iter().collect();
        });
    }

    /// Shows everything as it was before.
    pub fn restore(&mut self, loaded: Loaded, window: &mut Window, cx: &mut Context<Self>) {
        self.take_state(loaded.state, cx);
        for saved in loaded.drafts {
            if let Some(pane) = self.known_pane(&saved.session, &saved.chat, cx).cloned() {
                pane.update(cx, |pane, cx| pane.restore(saved, cx));
                continue;
            }
            // A session that doesn't exist yet is only here, and prompts have to go out.
            let is_urgent = saved.start.is_some() || !saved.draft.sent().is_empty();
            if !is_urgent {
                self.drafts.push(saved);
                continue;
            }
            let (key, chat) = (saved.session.clone(), saved.chat.clone());
            let pane = self.make(key, chat, Some(saved), window, cx);
            self.panes.push(pane);
        }
        match self.state.shown.clone() {
            Some((key, chat)) => self.open_chat(key, chat, window, cx),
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
        self.state.list.by = wish.by;
        self.state.list.closed = closed;
        self.state.shown = self.pane().and_then(|pane| {
            let pane = pane.read(cx);
            let is_kept = !pane.is_new() || !pane.is_blank(cx);
            is_kept.then(|| (pane.key.clone(), pane.chat.clone()))
        });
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
                    "Kedge can't save what you've written. {problem} If you close it now, that will \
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
            Some(pane) => pane.read(cx).is_settled(),
            None => self.hosts.read(cx).here().sessions.is_complete,
        }
    }

    /// Whether something would be lost if the window changed now: an image that's still loading, or
    /// what the user is just choosing.
    pub fn is_busy(&self, cx: &App) -> bool {
        let mut panes = self.panes.iter();
        super::is_choosing(cx) || panes.any(|pane| pane.read(cx).editor.read(cx).is_busy())
    }

    /// Whether the user is in the middle of something that the next window wouldn't know about.
    pub fn is_in_use(&self, window: &mut Window, cx: &mut App) -> bool {
        self.is_dragging
            || self.picker.is_some()
            || self.renaming.is_some()
            || window.has_active_dialog(cx)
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
        let own = cx.try_global::<Here>();
        let own = own.map(|here| here.versioned.own.name.clone());
        let before = self.state.heard.clone();
        let news = change::news(about, own.as_deref(), &mut self.state.heard);
        if self.state.heard != before {
            self.save_soon(cx);
        }
        for notable in news {
            let notification = match notable {
                Notable::New(about) => Notification::new()
                    .icon(Icon::Anchor.in_button())
                    .title("Kedge has changed")
                    .message(about),
                Notable::Failed(problem) => Notification::error(problem)
                    .title("The other version doesn't work")
                    .autohide(false),
            };
            window.push_notification(notification, cx);
        }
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
                this.start(None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::ToggleList, _, cx| this.toggle_list(cx)))
            .on_action(cx.listener(|this, _: &commands::FindSession, window, cx| {
                this.find_session(window, cx);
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
            .on_action(cx.listener(|this, _: &commands::SendLater, _, cx| {
                this.with_pane(cx, |pane, cx| pane.send_prompt(When::Later, cx));
            }))
            .on_action(cx.listener(|this, _: &commands::Stop, _, cx| {
                this.with_pane(cx, Pane::stop);
            }))
            .on_action(cx.listener(|this, _: &commands::Allow, window, cx| {
                this.with_pane(cx, |pane, cx| pane.answer(true, window, cx));
            }))
            .on_action(cx.listener(|this, _: &commands::Deny, window, cx| {
                this.with_pane(cx, |pane, cx| pane.answer(false, window, cx));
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
                this.rename(window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::Delete, window, cx| {
                if let Some(pane) = this.pane() {
                    let key = pane.read(cx).key.clone();
                    this.ask_to_delete(key, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &commands::Archive, _, cx| this.archive(cx)))
            .on_action(cx.listener(|this, _: &commands::MarkUnread, _, cx| this.mark_unread(cx)))
            .on_action(cx.listener(|this, _: &commands::OpenFolder, _, cx| this.open_folder(cx)))
            .on_action(cx.listener(|this, _: &commands::CopyId, _, cx| this.copy_id(cx)))
            .on_action(cx.listener(|_, _: &commands::FullScreen, window, _| {
                window.toggle_fullscreen();
            }))
            .on_action(cx.listener(|this, _: &commands::OpenSettings, window, cx| {
                if !window.has_active_dialog(cx) {
                    Preferences::open(&this.hosts, window, cx);
                }
            }))
            .on_action(cx.listener(|_, _: &commands::LargerText, _, cx| {
                change_settings(cx, |settings| {
                    settings.text = settings.text.larger().unwrap_or(settings.text);
                });
            }))
            .on_action(cx.listener(|_, _: &commands::SmallerText, _, cx| {
                change_settings(cx, |settings| {
                    settings.text = settings.text.smaller().unwrap_or(settings.text);
                });
            }))
            .on_action(cx.listener(|_, _: &commands::NormalText, _, cx| {
                change_settings(cx, |settings| settings.text = TextSize::default());
            }))
            .on_action(cx.listener(|this, _: &commands::Quit, window, cx| {
                if this.is_ready_to_close(window, cx) {
                    cx.quit();
                }
            }))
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

    fn archive(&mut self, cx: &mut Context<Self>) {
        let hosts = self.hosts.read(cx);
        let entry = self.pane().and_then(|pane| hosts.entry(&pane.read(cx).key));
        if let Some(is_archived) = entry.map(|entry| entry.is_archived) {
            self.with_pane(cx, |pane, cx| pane.archive(!is_archived, cx));
        }
    }

    fn mark_unread(&mut self, cx: &mut Context<Self>) {
        self.stays_new = self.pane().map(|pane| pane.read(cx).key.clone());
        self.with_pane(cx, Pane::mark_unread);
    }

    fn open_folder(&self, cx: &mut Context<Self>) {
        let folder = self.pane().and_then(|pane| pane.read(cx).folder(cx));
        if let Some(folder) = folder {
            cx.reveal_path(&folder);
        }
    }

    fn copy_id(&self, cx: &mut Context<Self>) {
        if let Some(pane) = self.pane() {
            let id = pane.read(cx).key.id().to_owned();
            cx.write_to_clipboard(ClipboardItem::new_string(id));
        }
    }

    fn drag_to(&mut self, width: f32, cx: &mut Context<Self>) {
        if self.is_dragging {
            self.state.list.width = width.clamp(NARROWEST_LIST, WIDEST_LIST);
            self.save_soon(cx);
            cx.notify();
        }
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.is_dragging) {
            cx.notify();
        }
    }
}
