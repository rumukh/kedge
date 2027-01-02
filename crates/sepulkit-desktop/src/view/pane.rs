//! A session: the conversation, the prompts that wait, and the editor for the next one.
//!
//! Each chat of a session has a pane of its own. Panes of sessions that were open lately stay, so
//! going back to them takes no time.

use std::{
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use ahp_types::{
    common::Uri,
    errors::ahp_error_codes::{NOT_FOUND, SESSION_NOT_FOUND},
    state::{ChatState, ModelSelection, PendingMessage, PendingMessageKind},
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, DispatchPhase, Div, DragMoveEvent, Entity,
    EventEmitter, ExternalPaths, FocusHandle, Focusable, HitboxBehavior, InteractiveElement as _,
    IntoElement, MouseButton, MouseUpEvent, ParentElement as _, Render, SharedString, Styled as _,
    Subscription, Task, Window, canvas,
    component::{Sizable as _, WindowExt as _, button::Button},
    div,
};
use sepulkit_core::id::PromptId;
use sepulkit_editor::{Draft, Editor};
use sepulkit_link::{client::Failure, extension::SessionExtra};
use sepulkit_panels::{Extensions, commands::Order};
use sepulkit_transcript::{
    contents::Read,
    document::{Mention, Position},
    gallery::Look,
    recording::{Recording, Source},
    view::{self as transcript_view, Progressed, Scrolled, Transcript},
    want::Want,
};

use super::{
    commands,
    hosts::{Changed, Hosts},
    look::Look as _,
    sound,
    start::{self, Start},
};
use crate::{
    folder::{Folder, Workplace},
    host::{self, Host, News, Skill},
    key::{HostId, SessionKey},
    message,
    note::Note,
    outbox::{OnItsWay, Outbox, PATIENCE, Packed},
    settings::Settings,
    store::{self, Saved, Store},
    work::{Undone, When},
};

mod asks;
mod background;
mod composer;
mod find;
mod models;
mod notes;
mod orders;
mod outbox;
mod suggest;
mod waiting;

/// How many turns come at first. The transcript asks for older ones when the user gets there.
const TURNS: u32 = 10;

/// A chat with more turns than this needs a lot of memory.
const MOST_TURNS: usize = 100;

/// How long the second Escape can take.
const INTERRUPT: Duration = Duration::from_secs(2);

/// How old the saved draft can be. With the time that the disk needs, it's less than a second.
const SAVE_AFTER: Duration = Duration::from_millis(300);

/// Lines of text get hard to read if they're longer, as a multiple of the font's size. It's the
/// same in the transcript.
pub const WIDEST: f32 = 54.0;

pub enum Event {
    /// The list may have to show it in another way.
    Changed,
    /// The session exists now.
    Started,
    /// There has never been such a session.
    NeverThere,
    /// The user is at another place in the chat.
    Scrolled,
    /// The user wants to see an image of the conversation large.
    Look(Look),
    /// A command of an extension can run now, because its session is there. If it comes from a
    /// prompt, [`Pane::command_ended`] wants to know when it's over.
    Run(Order, Option<PromptId>),
}

pub struct Pane {
    hosts: Entity<Hosts>,
    pub key: SessionKey,
    pub chat: Uri,
    /// Has it until there's something that can do more with it.
    focus: FocusHandle,
    /// Only while there's no such session yet.
    start: Option<Entity<Start>>,
    transcript: Option<Entity<Transcript>>,
    /// As long as the user looks for something in there, and what that was the last time.
    finder: Option<find::Finder>,
    sought: SharedString,
    /// Where the user was the last time, until the chat is there.
    place: Option<Position>,
    /// The same for what they've found here in a search of all conversations. It counts more.
    mention: Option<Mention>,
    pub editor: Entity<Editor>,
    /// When the next prompt that the user sends should reach the agent, if they have said that.
    when: Option<When>,
    /// Prompts that the host doesn't have yet.
    outbox: Outbox,
    /// See [`Self::set_leaving`].
    is_leaving: bool,
    /// Those of the prompts that the draft still has that are commands of extensions.
    orders: Vec<PromptId>,
    /// Those of them that are in the outbox, because their session has to be there first.
    early: HashMap<PromptId, Order>,
    waiting: waiting::Waiting,
    background: background::Background,
    models: models::Models,
    /// The model that the user has chosen for a session that doesn't exist yet.
    model: Option<ModelSelection>,
    /// The turn that the user has just stopped.
    stopping: Option<String>,
    /// The user has pressed Escape once. As long as this waits, the second time stops the agent.
    interrupting: Option<Task<()>>,
    /// Asks the host for the session.
    following: Task<()>,
    /// Why there's nothing to see.
    trouble: Option<Trouble>,
    /// See [`Self::doubt`].
    is_unsure: bool,
    opened: Instant,
    /// Something that the user wanted didn't work.
    problem: Option<SharedString>,
    /// Notes that the user doesn't want to see any more.
    hidden: Vec<Note>,
    /// Whether the folder is trusted, as long as the user has neither said it nor sent anything.
    trust: Option<Folder>,
    placeholder: String,
    /// The user wants a new automation, and hasn't said it yet.
    hint: Option<Hint>,
    /// Looks for files.
    looking: Task<()>,
    /// See [`Self::set_known_skills`].
    known_skills: Vec<Skill>,
    /// They have commands that the user can write into a prompt.
    extending: Option<(Entity<Extensions>, Subscription)>,
    /// The skills that the editor knows.
    commands: Vec<String>,
    /// The beginning of what the user is writing, as it was saved last.
    line: SharedString,
    saving: Option<Task<()>>,
    /// The draft is still being read. Until it's here, nothing may take its place on the disk.
    is_restoring: bool,
    /// Files that the user holds over this, and doesn't let go of yet.
    dropping: Option<ExternalPaths>,
    _subscriptions: Vec<Subscription>,
}

/// Where somebody who wants a new automation sees what to write.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hint {
    /// In the empty editor.
    Inside,
    /// Above it, because there's something else in it that the user hasn't sent yet.
    Above,
}

enum Trouble {
    /// There's no such session any more.
    Gone,
    /// The host can't show it, for this reason. Maybe it can the next time.
    NotShown(SharedString),
}

impl Trouble {
    fn text(&self) -> SharedString {
        match self {
            Self::Gone => "This session doesn't exist any more.".into(),
            Self::NotShown(why) => format!("This session can't be opened. {why}").into(),
        }
    }
}

impl EventEmitter<Event> for Pane {}

impl Focusable for Pane {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.transcript {
            _ if self.can_write(cx) => self.editor.focus_handle(cx),
            Some(transcript) => transcript.focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}

impl Pane {
    /// A session that the host has.
    pub fn open(
        hosts: Entity<Hosts>,
        key: SessionKey,
        chat: Uri,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut pane = Self::new(hosts, key, chat, window, cx);
        pane.follow(cx);
        pane
    }

    /// A session that comes into being with its first prompt.
    pub fn start(
        hosts: Entity<Hosts>,
        key: SessionKey,
        place: Option<Workplace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let chat = key.chat();
        let mut pane = Self::new(hosts, key, chat, window, cx);
        pane.begin(place, window, cx);
        pane
    }

    /// Asks where the agent should work.
    fn begin(&mut self, place: Option<Workplace>, window: &mut Window, cx: &mut Context<Self>) {
        let (hosts, host) = (self.hosts.clone(), self.key.host.clone());
        let start = cx.new(|cx| Start::new(hosts, host, place, window, cx));
        let heard = cx.subscribe_in(&start, window, |this, _, event, window, cx| {
            this.look_for_obstacles(cx);
            let start = this.start.as_ref();
            let is_ready = start.is_some_and(|start| start.read(cx).obstacle(cx).is_none());
            let is_covered = window.has_active_dialog(cx);
            match event {
                // A device may take so long to find the folder that the user is in a dialog by then.
                start::Event::Chosen if is_ready && !is_covered => {
                    window.focus(&this.editor.focus_handle(cx), cx);
                }
                start::Event::Moved(host) => return this.move_to(host, window, cx),
                _ => {}
            }
            this.save_soon(cx);
            cx.emit(Event::Changed);
            cx.notify();
        });
        let refused = cx.subscribe_in(&self.editor, window, |this, _, event, window, cx| {
            if let (sepulkit_editor::Event::Refused, Some(start)) = (event, &this.start) {
                start.update(cx, |start, cx| start.show_what_is_missing(window, cx));
            }
        });
        self._subscriptions.extend([heard, refused]);
        self.start = Some(start);
        self.look_for_obstacles(cx);
    }

    fn new(
        hosts: Entity<Hosts>,
        key: SessionKey,
        chat: Uri,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(window, cx);
            editor.set_is_elsewhere(!key.host.is_here());
            editor
        });
        let subscriptions = vec![
            cx.subscribe(&hosts, Self::host_changed),
            cx.subscribe(&editor, Self::editor_changed),
            cx.observe_global::<Settings>(Self::settings_changed),
        ];
        let mut pane = Self {
            hosts,
            key,
            chat,
            focus: cx.focus_handle(),
            start: None,
            transcript: None,
            finder: None,
            sought: SharedString::default(),
            place: None,
            mention: None,
            editor,
            when: None,
            outbox: Outbox::default(),
            is_leaving: false,
            orders: Vec::new(),
            early: HashMap::new(),
            waiting: waiting::Waiting::new(cx),
            background: background::Background::default(),
            models: models::Models::default(),
            model: None,
            stopping: None,
            interrupting: None,
            following: Task::ready(()),
            trouble: None,
            is_unsure: false,
            opened: Instant::now(),
            problem: None,
            hidden: Vec::new(),
            trust: None,
            placeholder: String::new(),
            hint: None,
            looking: Task::ready(()),
            known_skills: Vec::new(),
            extending: None,
            commands: Vec::new(),
            line: SharedString::default(),
            saving: None,
            is_restoring: false,
            dropping: None,
            _subscriptions: subscriptions,
        };
        pane.settings_changed(cx);
        pane.look_at_chat(cx);
        pane.tell_what_enter_does(cx);
        pane.word_later(cx);
        pane
    }

    fn settings_changed(&mut self, cx: &mut Context<Self>) {
        let enter_sends = !cx.global::<Settings>().enter_is_new_line;
        self.editor
            .update(cx, |editor, _| editor.set_enter_sends(enter_sends));
        cx.notify();
    }

    pub fn host<'a>(&self, cx: &'a App) -> &'a Host {
        self.hosts.read(cx).get(&self.key.host)
    }

    pub fn state<'a>(&self, cx: &'a App) -> Option<&'a ChatState> {
        self.host(cx).chat(&self.chat)
    }

    /// Where the user was. Without a place, it's the end.
    pub fn go_to(&mut self, place: Option<Position>, cx: &mut Context<Self>) {
        let Some(transcript) = &self.transcript else {
            (self.place, self.mention) = (place, None);
            return;
        };
        transcript.update(cx, |transcript, cx| match place {
            Some(place) => transcript.go_to(place, cx),
            None => transcript.go_to_end(cx),
        });
    }

    /// Shows what a search of all conversations has found here. Ctrl+F then goes on from there.
    pub fn go_to_mention(&mut self, mention: Mention, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_finding(window, cx);
        self.sought = SharedString::default();
        match &self.transcript {
            Some(transcript) => transcript.update(cx, |it, cx| it.go_to_mention(mention, cx)),
            None => self.mention = Some(mention),
        }
    }

    /// Where the user is in the chat, or that it's the end. `None` if there's no chat yet.
    pub fn place(&self, cx: &App) -> Option<Option<Position>> {
        let transcript = self.transcript.as_ref()?;
        Some(transcript.read(cx).position())
    }

    pub fn is_new(&self) -> bool {
        self.start.is_some()
    }

    /// Whether it's new, and the user doesn't want any folder for it.
    pub fn is_new_chat(&self, cx: &App) -> bool {
        let place = self.start.as_ref().map(|start| start.read(cx).place());
        place == Some(Some(&Workplace::Chat))
    }

    /// Whether the user can still say on which device this session should be.
    pub fn can_move(&self, cx: &App) -> bool {
        let start = self.start.as_ref();
        let has_place = start.is_none_or(|start| start.read(cx).place().is_some());
        !has_place && !self.is_locked() && !self.is_restoring
    }

    /// The user wants a chat. If this is a new session that has no folder yet, it becomes one, with whatever they have
    /// already written.
    pub fn become_chat(&self, cx: &mut Context<Self>) -> bool {
        let start = self.start.clone().filter(|_| self.can_move(cx));
        let Some(start) = start else { return false };
        start.update(cx, |start, cx| start.choose_chat(cx));
        true
    }

    /// The session should be on another device. What the user has already written goes there, too.
    pub fn move_to(&mut self, host: &HostId, window: &mut Window, cx: &mut Context<Self>) {
        let start = self.start.clone().filter(|_| self.can_move(cx));
        let Some(start) = start.filter(|_| self.key.host != *host) else {
            return;
        };
        let key = SessionKey::new(host, &self.key.session);
        let before = std::mem::replace(&mut self.key, key);
        start.update(cx, |start, cx| start.set_host(host.clone(), window, cx));
        let is_elsewhere = !host.is_here();
        self.editor
            .update(cx, |editor, cx| editor.move_to(is_elsewhere, cx));
        // Each device has its own models.
        let model = self.model.take();
        self.model = model.filter(|model| self.host(cx).model(&model.id).is_some());
        self.models = models::Models::default();
        self.problem = None;
        self.tell_skills(cx);
        self.save(cx);
        if let Some(store) = cx.try_global::<Store>() {
            store.remove_draft(&before, &self.chat);
        }
        self.look_for_obstacles(cx);
        cx.emit(Event::Changed);
        cx.notify();
    }

    /// This was the page for a new session, but nothing says any more what the user has chosen
    /// there. Maybe the session exists by now. If it doesn't, this becomes such a page again.
    pub fn doubt(&mut self) {
        self.is_unsure = self.start.is_none();
    }

    /// Whether the host doesn't have this session any more.
    pub fn is_gone(&self) -> bool {
        matches!(self.trouble, Some(Trouble::Gone))
    }

    /// There's no such session, so this becomes the page for a new one. What the user has written is
    /// still there.
    pub fn start_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.start.is_some() || self.is_restoring {
            return;
        }
        let key = SessionKey::fresh(&self.key.host);
        let chat = std::mem::replace(&mut self.chat, key.chat());
        let before = std::mem::replace(&mut self.key, key);
        self.following = Task::ready(());
        self.trouble = None;
        self.is_unsure = false;
        self.transcript = None;
        self.finder = None;
        self.place = None;
        self.mention = None;
        self.stopping = None;
        self.hidden.clear();
        self.begin(None, window, cx);
        self.editor
            .update(cx, |editor, cx| editor.set_waiting(Vec::new(), cx));
        self.bring_back(
            "Its session doesn't exist any more. You can send it to a new one.",
            cx,
        );
        self.save(cx);
        if let Some(store) = cx.try_global::<Store>() {
            store.remove_draft(&before, &chat);
        }
        cx.emit(Event::Changed);
        cx.notify();
    }

    /// Whether the user has written nothing yet.
    pub fn is_blank(&self, cx: &App) -> bool {
        let editor = self.editor.read(cx);
        let is_sending = self.outbox.iter().any(|sending| !sending.is_removal());
        !is_sending && editor.is_empty() && !editor.is_leaving() && !self.is_restoring
    }

    /// Whether nothing gets lost if this isn't here any more.
    pub fn can_close(&self, cx: &App) -> bool {
        self.is_blank(cx) && self.outbox.is_empty() && self.editor.read(cx).draft().is_empty()
    }

    /// Whether it has many more turns than the user would miss if it was opened again. That's so after a
    /// search, because that has loaded all of them.
    pub fn is_overlong(&self, cx: &App) -> bool {
        let is_at_end = self.place(cx) == Some(None) && !self.is_finding();
        let turns = self.state(cx).map_or(0, |chat| chat.turns.len());
        is_at_end && turns > MOST_TURNS
    }

    /// `None` as long as nobody knows it.
    pub fn title(&self, cx: &App) -> Option<SharedString> {
        let title = if self.start.is_some() {
            let first = self.outbox.iter().find(|sending| !sending.is_removal());
            first.map_or_else(|| self.line.clone(), |sending| (&sending.line).into())
        } else {
            let entry = self.hosts.read(cx).entry(&self.key);
            let title = entry.map(|entry| &entry.title);
            let title = title.or_else(|| Some(&self.host(cx).session(&self.key.session)?.title));
            title?.clone().into()
        };
        Some(match title.is_empty() {
            true if self.is_new_chat(cx) => "New chat".into(),
            true => "New session".into(),
            false => title,
        })
    }

    /// Where keys go when the user comes here.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        match &self.start {
            Some(start) if start.read(cx).place().is_none() => {
                let start = start.clone();
                start.update(cx, |start, cx| start.focus(window, cx));
            }
            _ => window.focus(&self.focus_handle(cx), cx),
        }
    }

    /// Where the agent works, or will work.
    pub fn folder(&self, cx: &App) -> Option<Folder> {
        if let Some(start) = &self.start {
            return start.read(cx).folder().cloned();
        }
        let entry = self.hosts.read(cx).entry(&self.key)?;
        entry.folder.clone()
    }

    /// What the editor says as long as it's empty.
    pub fn placeholder(&self) -> &str {
        &self.placeholder
    }

    /// Whether there's a prompt. The user doesn't have to wait for the chat before writing one.
    pub fn can_write(&self, cx: &App) -> bool {
        if self.start.is_some() {
            return true;
        }
        match self.state(cx) {
            // It can't be sent, but whoever has written it wants to have it.
            _ if self.is_over(cx) => !self.editor.read(cx).is_empty(),
            Some(chat) => !host::is_read_only(chat.interactivity.as_ref()),
            None => self.chat == self.key.chat(),
        }
    }

    fn is_over(&self, cx: &App) -> bool {
        let entry = self.hosts.read(cx).entry(&self.key);
        let is_damaged = entry.is_some_and(|entry| entry.damage.is_some());
        self.trouble.is_some() || is_damaged || !self.host(cx).can_change()
    }

    /// Whether the user can tell the agent something new here. If it has asked something, it would take
    /// that for the answer.
    pub fn can_tell(&self, cx: &App) -> bool {
        self.can_write(cx) && !self.is_over(cx) && !self.is_asking(cx)
    }

    /// The turn that the agent works on.
    fn turn<'a>(&self, cx: &'a App) -> Option<&'a str> {
        let turn = self.state(cx)?.active_turn.as_ref()?;
        Some(&turn.id)
    }

    /// What the host says about the session, besides what AHP has.
    pub fn extra(&self, cx: &App) -> SessionExtra {
        let session = self.host(cx).session(&self.key.session);
        session.map(host::extra).unwrap_or_default()
    }

    /// Why a prompt that the user has sent takes so long to get to the host.
    pub fn trouble(&self) -> Option<&str> {
        let mut problems = self.outbox.iter().filter_map(|it| it.problem.as_deref());
        problems.next()
    }

    /// Whether the agent waits for an answer.
    pub fn is_asking(&self, cx: &App) -> bool {
        self.state(cx).is_some_and(host::is_asking)
    }

    /// Asks the host for everything about the session, and for what changes in it.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let link = self.host(cx).link.clone();
        let channels = [
            (self.key.session.clone(), None),
            (self.chat.clone(), Some(TURNS)),
        ];
        self.following = cx.spawn(async move |this, cx| {
            for (channel, turns) in channels {
                if let Err(problem) = link.subscribe(&channel, turns).await {
                    let _ = this.update(cx, |this, cx| this.not_shown(&problem, cx));
                    return;
                }
            }
        });
    }

    fn not_shown(&mut self, problem: &Failure, cx: &mut Context<Self>) {
        if self.transcript.is_some() {
            // An old state is better than none.
            self.problem = Some(problem.to_string().into());
        } else if matches!(problem.code(), Some(NOT_FOUND | SESSION_NOT_FOUND)) {
            self.has_gone(cx);
        } else {
            self.trouble = Some(Trouble::NotShown(problem.to_string().into()));
            self.look_for_obstacles(cx);
            self.deliver(cx);
        }
        cx.notify();
    }

    fn has_gone(&mut self, cx: &mut Context<Self>) {
        self.trouble = Some(Trouble::Gone);
        self.transcript = None;
        self.finder = None;
        self.look_for_obstacles(cx);
        self.deliver(cx);
        if self.is_unsure {
            cx.emit(Event::NeverThere);
        }
        cx.notify();
    }

    /// Asks once more for a session that the host couldn't show.
    pub fn try_again(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.trouble, Some(Trouble::NotShown(_))) {
            return;
        }
        self.trouble = None;
        self.opened = Instant::now();
        self.follow(cx);
        self.word_later(cx);
        self.look_for_obstacles(cx);
        cx.notify();
    }

    /// Says what's going on if it takes longer than usual.
    fn word_later(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn host_changed(&mut self, _: Entity<Hosts>, changed: &Changed, cx: &mut Context<Self>) {
        if changed.host != self.key.host {
            return;
        }
        match &changed.news {
            News::Opened(chat) if *chat == self.chat => self.chat_opened(cx),
            News::Chat(chat) if *chat == self.chat => self.chat_changed(cx),
            News::Session(session) if *session == self.key.session => {
                self.tell_scope(cx);
                self.ask_for_trust(cx);
                self.look_for_obstacles(cx);
                self.tell_skills(cx);
                cx.notify();
            }
            News::Gone(channel) if *channel == self.chat || *channel == self.key.session => {
                self.has_gone(cx);
            }
            News::Models => {
                self.tell_models(cx);
                cx.notify();
            }
            News::Connection => {
                if self.host(cx).is_connected() {
                    self.outbox.connected();
                    self.try_again(cx);
                } else {
                    self.bring_commands_back(cx);
                }
                cx.notify();
            }
            News::About => {
                self.tell_device(cx);
                self.look_for_obstacles(cx);
                cx.notify();
            }
            News::Device => {
                self.look_for_the_end(cx);
                self.tell_device(cx);
                self.extensions_changed(cx);
                self.look_for_obstacles(cx);
                cx.notify();
            }
            _ => {}
        }
    }

    fn chat_opened(&mut self, cx: &mut Context<Self>) {
        self.trouble = None;
        self.is_unsure = false;
        self.look_at_chat(cx);
        if self.start.take().is_some() {
            cx.emit(Event::Started);
        }
        self.look_for_obstacles(cx);
        self.deliver(cx);
        cx.notify();
    }

    /// Whether everything is here, or nothing more is going to come for now.
    pub fn is_settled(&self, cx: &App) -> bool {
        let is_away = || !self.host(cx).is_there(Instant::now());
        let is_here = self.start.is_some() || self.transcript.is_some();
        is_here || self.trouble.is_some() || is_away()
    }

    /// Another window is about to show this session, and has everything that's in here. From then
    /// on, this one doesn't send anything, or the agent could get it twice.
    pub fn set_leaving(&mut self, is_leaving: bool, cx: &mut Context<Self>) {
        self.is_leaving = is_leaving;
        self.outbox_changed(cx);
    }

    /// Shows the chat if the host has sent it.
    fn look_at_chat(&mut self, cx: &mut Context<Self>) {
        let (host, chat) = (self.key.host.clone(), self.chat.clone());
        let document = self.hosts.update(cx, |hosts, _| {
            let host = hosts.get_mut(&host);
            host.take_document(&chat)
        });
        if let Some(transcript) = &self.transcript {
            // It was there before. Taking a long one apart takes a while.
            cx.background_spawn(async move { drop(document) }).detach();
            transcript.update(cx, |transcript, cx| {
                transcript.opened_again(cx);
                transcript.try_images_again(cx);
            });
            return self.chat_changed(cx);
        }
        let Some(document) = document else { return };
        let hosts = self.hosts.clone();
        let source = Rc::new(move |cx: &App, show: &mut dyn FnMut(&ChatState)| {
            if let Some(chat) = hosts.read(cx).get(&host).chat(&chat) {
                show(chat);
            }
        });
        let (place, mention) = (self.place.take(), self.mention.take());
        let transcript = cx.new(|cx| {
            let mut transcript = Transcript::new(document, source, cx);
            transcript.set_shows_stop(false, cx);
            match (mention, place) {
                (Some(mention), _) => transcript.go_to_mention(mention, cx),
                (None, Some(place)) => transcript.go_to(place, cx),
                (None, None) => {}
            }
            transcript
        });
        let wants = cx.subscribe(&transcript, |this, _, want: &Want, cx| {
            this.carry_out(want.clone(), cx);
        });
        let moves = cx.subscribe(&transcript, |_, _, _: &Scrolled, cx| {
            cx.emit(Event::Scrolled);
        });
        let progress = cx.subscribe(&transcript, |_, _, _: &Progressed, cx| cx.notify());
        self._subscriptions.extend([wants, moves, progress]);
        self.transcript = Some(transcript);
        self.tell_device(cx);
        self.tell_models(cx);
        self.tell_painters(cx);
        self.chat_changed(cx);
        self.learn_earlier_prompts(cx);
        self.look_for_text(cx);
    }

    /// Each question in the conversation says on which device something would happen.
    fn tell_device(&self, cx: &mut Context<Self>) {
        let Some(transcript) = &self.transcript else {
            return;
        };
        let host = self.host(cx);
        let place = host
            .place()
            .map(|place| SharedString::from(place.to_owned()));
        let (can_change, can_allow_all) = (host.can_change(), host.can_allow_all());
        transcript.update(cx, |transcript, cx| {
            transcript.set_device(place, cx);
            transcript.set_view_only(!can_change, cx);
            transcript.set_offers_all(can_allow_all, cx);
        });
        self.tell_scope(cx);
    }

    fn tell_scope(&self, cx: &mut Context<Self>) {
        let scope = self.scope(cx);
        if let Some(transcript) = &self.transcript {
            transcript.update(cx, |transcript, _| transcript.set_scope(scope));
        }
    }

    fn learn_earlier_prompts(&self, cx: &mut Context<Self>) {
        let Some(chat) = self.state(cx) else { return };
        let turns = chat.turns.iter().map(|turn| &turn.message);
        let running = chat.active_turn.iter().map(|turn| &turn.message);
        let earlier = message::earlier(turns.chain(running));
        self.editor
            .update(cx, |editor, _| editor.set_earlier(earlier));
    }

    fn tell_models(&self, cx: &mut Context<Self>) {
        let Some(transcript) = &self.transcript else {
            return;
        };
        let models = self.host(cx).models.iter();
        let models = models.map(|model| (model.id.clone(), model.name.clone()));
        let models = models.collect();
        transcript.update(cx, |transcript, cx| transcript.set_models(models, cx));
    }

    /// Something has happened in the chat. While the agent writes, that's very often.
    fn chat_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(transcript) = &self.transcript {
            transcript.update(cx, |transcript, cx| transcript.changed(cx));
        }
        let turn = self.turn(cx).map(str::to_owned);
        if self.stopping.is_some() && self.stopping != turn {
            self.stopping = None;
        }
        self.tell_what_enter_does(cx);
        self.tell_waiting(cx);
    }

    fn look_for_obstacles(&mut self, cx: &mut Context<Self>) {
        let obstacle = match (&self.start, &self.trouble) {
            (Some(start), _) => start.read(cx).obstacle(cx),
            (None, Some(trouble)) => Some(trouble.text().into()),
            (None, None) => {
                let watched = self.host(cx).only_watched();
                watched.or_else(|| self.all_notes(cx).iter().find_map(Note::obstacle))
            }
        };
        self.editor
            .update(cx, |editor, cx| editor.set_obstacle(obstacle, cx));
        self.tell_what_enter_does(cx);
    }

    /// The prompts that wait, in the order in which the agent gets them.
    fn all_waiting<'a>(&self, cx: &'a App) -> Vec<&'a PendingMessage> {
        let waiting = self
            .state(cx)
            .and_then(|chat| chat.queued_messages.as_ref());
        let mut waiting: Vec<_> = waiting.into_iter().flatten().collect();
        waiting.sort_by_key(|it| it.kind != Some(PendingMessageKind::Steering));
        waiting
    }

    fn find_waiting<'a>(&self, id: &str, cx: &'a App) -> Option<&'a PendingMessage> {
        crate::outbox::find_waiting(self.state(cx)?, id)
    }
}

/// What the user wants.
impl Pane {
    fn editor_changed(
        &mut self,
        _: Entity<Editor>,
        event: &sepulkit_editor::Event,
        cx: &mut Context<Self>,
    ) {
        match event {
            sepulkit_editor::Event::Changed => {
                if self.hint == Some(Hint::Inside) && !self.editor.read(cx).is_empty() {
                    self.end_automation(cx);
                }
                self.save_soon(cx);
            }
            sepulkit_editor::Event::Send(outgoing) => self.send(outgoing.clone(), cx),
            sepulkit_editor::Event::Query(query) => self.look_for(query, cx),
            // The user may have held up a prompt by changing it.
            sepulkit_editor::Event::Kept(_) => self.outbox_changed(cx),
            sepulkit_editor::Event::Refused => {}
        }
        cx.notify();
    }

    /// The user wants a new automation, and this agent should set it up. If they've already begun to write
    /// something else, that stays.
    pub fn begin_automation(&mut self, cx: &mut Context<Self>) {
        self.hint = Some(match self.editor.read(cx).is_empty() {
            true => Hint::Inside,
            false => Hint::Above,
        });
        self.tell_what_enter_does(cx);
        cx.notify();
    }

    /// They've said it, or they do something else now.
    pub fn end_automation(&mut self, cx: &mut Context<Self>) {
        if self.hint.take().is_some() {
            self.tell_what_enter_does(cx);
            cx.notify();
        }
    }

    /// When the agent gets a prompt that's just sent, without a word about that.
    pub fn when_of_enter(&self, cx: &App) -> When {
        crate::waiting::usual(self.host(cx), &self.key.session, self.state(cx))
    }

    /// Sends what's in the editor. `when` is what the user has said about when the agent should get it.
    pub fn send_prompt(&mut self, when: Option<When>, cx: &mut Context<Self>) {
        self.when = when;
        self.editor.update(cx, |editor, cx| editor.send(cx));
        // It doesn't always send something. For example, the user may have to look at it first.
        // Then this doesn't count for the next prompt.
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = this.update(cx, |this, cx| {
                if !this.editor.read(cx).is_leaving() {
                    this.when = None;
                }
            });
        });
    }

    /// What the user wants in the transcript.
    fn carry_out(&mut self, want: Want, cx: &mut Context<Self>) {
        let link = self.host(cx).link.clone();
        let chat = self.chat.clone();
        let Some(transcript) = self.transcript.as_ref().map(Entity::downgrade) else {
            return;
        };
        match want {
            Want::Read(read) => {
                let params = read.params(chat);
                let content = cx.background_spawn(async move { link.read(params).await });
                cx.spawn(async move |_, cx| {
                    let content = content.await.map_err(|problem| problem.to_string());
                    let _ = transcript
                        .update(cx, |transcript, cx| transcript.loaded(&read, content, cx));
                })
                .detach();
            }
            Want::ReadForSearch(read) => {
                let params = read.params(chat);
                let content = cx.background_spawn(async move { link.read(params).await });
                cx.spawn(async move |_, cx| {
                    let content = content.await.map_err(|problem| problem.to_string());
                    let _ = transcript.update(cx, |transcript, cx| {
                        transcript.read_for_search(&read, content, cx);
                    });
                })
                .detach();
            }
            Want::Image(order) => {
                let is_far = self.host(cx).device.is_some();
                let read = {
                    let order = order.clone();
                    async move { link.read_image(order, chat, is_far).await }
                };
                let content = cx.background_spawn(read);
                cx.spawn(async move |_, cx| {
                    let content = content.await.map_err(|problem| problem.to_string());
                    let _ = transcript.update(cx, |transcript, cx| {
                        transcript.image_loaded(&order, content, cx);
                    });
                })
                .detach();
            }
            Want::Undo(order) => {
                let (host, session) = (self.key.host.clone(), self.key.session.clone());
                let done = {
                    let (order, chat) = (order.clone(), chat.clone());
                    cx.background_spawn(async move { link.undo(&order, &session, &chat).await })
                };
                cx.spawn(async move |this, cx| {
                    let answer = match done.await {
                        Ok(Undone { answer, list }) => {
                            if let Some(mut list) = list {
                                if let Some(content) = list.content.take() {
                                    let _ = transcript.update(cx, |transcript, cx| {
                                        transcript.loaded(&list.read, Ok(content), cx);
                                    });
                                }
                                let _ = this.update(cx, |this, cx| {
                                    this.hosts.update(cx, |hosts, cx| {
                                        hosts.has_new_list(&host, &chat, order.turn(), &list, cx);
                                    });
                                });
                            }
                            Ok(answer)
                        }
                        Err(problem) => Err(problem.to_string()),
                    };
                    let _ = transcript.update(cx, |transcript, cx| {
                        transcript.undone(&order, answer, cx);
                    });
                })
                .detach();
            }
            Want::Look(look) => cx.emit(Event::Look(look)),
            Want::Play { recording, from } => self.play(&recording, from, cx),
            Want::Pause => sound::pause(cx),
            Want::Draw(order) => self.draw(order, cx),
            Want::Open(target) => {
                let place = self.host(cx).place();
                let refusal = place.and_then(|place| super::files::refusal(&target, place));
                if let Some(refusal) = refusal {
                    self.problem = Some(refusal.into());
                    return cx.notify();
                }
                let this = cx.weak_entity();
                let explain = move |problem: String, cx: &mut App| {
                    let _ = this.update(cx, |this, cx| {
                        this.problem = Some(problem.into());
                        cx.notify();
                    });
                };
                let folder = self.folder(cx);
                let folder = folder.as_ref().and_then(|it| it.here(&self.key.host));
                super::files::open(target, folder, explain, cx);
            }
            want => {
                let action = want.action();
                let all = match &want {
                    Want::ApproveAll { call, .. } => Some(call.clone()),
                    _ => None,
                };
                let refusal = self.host(cx).refusal(Instant::now());
                if let Some(refusal) = refusal.filter(|_| action.is_some() || all.is_some()) {
                    self.stopping = None;
                    let _ = transcript.update(cx, |transcript, cx| {
                        transcript.failed(&want, refusal, cx);
                    });
                    return cx.notify();
                }
                let cursor = match &want {
                    Want::LoadOlder { cursor } => Some(cursor.clone()),
                    _ => None,
                };
                let session = self.key.session.clone();
                let said = self.own_choice(true, self.scope(cx), cx);
                let done = cx.background_spawn(async move {
                    match (action, cursor, all) {
                        (Some(action), ..) => link.dispatch(&chat, &action).await.map(drop),
                        (None, Some(cursor), _) => link.load_older(&chat, &cursor).await,
                        // The host answers this question and all others with yes.
                        (None, None, Some(call)) => {
                            link.answer_allow_all(&session, call, said).await
                        }
                        (None, None, None) => link.sign_in(None).await,
                    }
                });
                cx.spawn(async move |this, cx| {
                    let Err(problem) = done.await else { return };
                    let _ = transcript.update(cx, |transcript, cx| {
                        transcript.failed(&want, problem.to_string(), cx);
                    });
                    if let Want::Stop { .. } = want {
                        // The user can try it once more.
                        let _ = this.update(cx, |this, cx| {
                            this.stopping = None;
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
        }
    }

    fn play(&self, recording: &Recording, from: Duration, cx: &mut Context<Self>) {
        let Some(transcript) = self.transcript.clone() else {
            return;
        };
        let read = match &recording.source {
            Source::Kept(read) => Some(read.clone()),
            Source::File(path) => {
                let folder = self.folder(cx);
                let uri = folder.and_then(|folder| folder.uri_of(path));
                uri.map(|uri| Read::whole(&uri, None))
            }
        };
        let (link, chat) = (self.host(cx).link.clone(), self.chat.clone());
        let load = async move {
            let read = read.ok_or("Nobody knows in which folder it is.")?;
            let content = link.read_all(read, chat).await;
            content.map_err(|problem| format!("It couldn't be loaded: {problem}"))
        };
        sound::play(&transcript, recording, from, load, cx);
    }

    /// People press Escape for many reasons. So the first time only says what the second one does.
    fn interrupt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.stop_finding(window, cx) {
            return;
        }
        let can_stop = self.turn(cx).is_some() && self.host(cx).can_change();
        if !can_stop || self.stopping.is_some() {
            return cx.propagate();
        }
        if self.interrupting.take().is_some() {
            return self.stop(cx);
        }
        self.interrupting = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(INTERRUPT).await;
            let _ = this.update(cx, |this, cx| {
                this.interrupting = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn transcript(&self) -> Option<&Entity<Transcript>> {
        self.transcript.as_ref()
    }

    /// Stops the agent.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.interrupting = None;
        if !self.host(cx).can_change() {
            return;
        }
        self.stopping = self.turn(cx).map(str::to_owned);
        if let Some(transcript) = &self.transcript {
            transcript.update(cx, |transcript, cx| transcript.stop(cx));
        }
        cx.notify();
    }

    /// Answers what the agent asks, as the buttons do. For a new session, it's whether the user
    /// trusts the folder.
    pub fn answer(&mut self, is_allowed: bool, window: &Window, cx: &mut Context<Self>) {
        if let Some(start) = &self.start {
            start.update(cx, |start, cx| start.answer(is_allowed, cx));
        }
        if let Some(transcript) = &self.transcript {
            transcript.update(cx, |transcript, cx| match is_allowed {
                true => transcript.approve(window, cx),
                false => transcript.deny(window, cx),
            });
        }
    }

    /// Does something with the host, and shows the reason if it doesn't work.
    fn try_to<F, E>(&mut self, work: F, cx: &mut Context<Self>)
    where
        F: Future<Output = Result<(), E>> + Send + 'static,
        E: ToString + Send + 'static,
    {
        cx.notify();
        self.problem = self.host(cx).refusal(Instant::now()).map(Into::into);
        if self.problem.is_some() {
            return;
        }
        let done = cx.background_spawn(work);
        cx.spawn(async move |this, cx| {
            if let Err(problem) = done.await {
                let _ = this.update(cx, |this, cx| {
                    this.problem = Some(problem.to_string().into());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn archive(&mut self, is_archived: bool, cx: &mut Context<Self>) {
        let (link, session) = (self.host(cx).link.clone(), self.key.session.clone());
        self.try_to(async move { link.archive(&session, is_archived).await }, cx);
    }

    pub fn rename(&mut self, title: String, cx: &mut Context<Self>) {
        let (link, session) = (self.host(cx).link.clone(), self.key.session.clone());
        self.try_to(async move { link.rename(&session, &title).await }, cx);
    }

    /// Whether the host has this session, or may have it by now.
    pub fn may_exist(&self) -> bool {
        self.start.is_none() || self.outbox.may_be_there()
    }

    /// From now on, nothing is saved, and nothing goes to the host. What was on its way there has
    /// come to an end when the result is ready.
    pub fn give_up(&mut self, cx: &mut Context<Self>) -> impl Future<Output = ()> + Send + use<> {
        self.saving = None;
        self.is_restoring = true;
        if let Some(store) = cx.try_global::<Store>() {
            store.remove_draft(&self.key, &self.chat);
        }
        self.outbox.close()
    }

    pub fn mark_unread(&mut self, cx: &mut Context<Self>) {
        let (link, session) = (self.host(cx).link.clone(), self.key.session.clone());
        self.try_to(async move { link.mark_read(&session, false).await }, cx);
    }

    /// From the prompt to the conversation, or back.
    pub fn switch_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let transcript = self.transcript.as_ref().map(|it| it.focus_handle(cx));
        match transcript.filter(|transcript| !transcript.contains_focused(window, cx)) {
            Some(transcript) => window.focus(&transcript, cx),
            None => self.focus_editor(window, cx),
        }
    }

    /// The model of the next question, and how hard it thinks.
    pub fn model(&self, cx: &App) -> Option<ModelSelection> {
        let host = self.host(cx);
        if self.start.is_some() {
            return self.model.clone().or_else(|| host.chosen(None));
        }
        host.chosen(Some(&self.key.session))
    }

    pub fn choose_model(&mut self, model: ModelSelection, cx: &mut Context<Self>) {
        if self.is_locked() {
            return;
        }
        if self.start.is_some() {
            self.model = Some(model);
            self.save_soon(cx);
            cx.notify();
            return;
        }
        let (link, chat) = (self.host(cx).link.clone(), self.chat.clone());
        self.try_to(async move { link.use_model(&chat, model).await }, cx);
    }
}

/// What survives the end of the app.
impl Pane {
    fn save_soon(&mut self, cx: &mut Context<Self>) {
        if self.saving.is_some() {
            return;
        }
        self.saving = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_AFTER).await;
            let _ = this.update(cx, |this, cx| this.save(cx));
        }));
    }

    /// Doesn't wait for the disk.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        self.saving = None;
        let Some(saved) = self.saved(cx) else { return };
        self.orders.clone_from(&saved.orders);
        let line = message::line(saved.draft.prompt());
        if *self.line != *line {
            self.line = line.into();
            cx.emit(Event::Changed);
            cx.notify();
        }
        if let Some(store) = cx.try_global::<Store>() {
            store.save_draft(saved);
        }
    }

    /// What the user is writing. `None` while the last draft is still being read.
    pub fn saved(&self, cx: &App) -> Option<Saved> {
        let start = self.start.as_ref().map(|start| {
            let start = start.read(cx);
            store::Start {
                folder: start.folder().cloned(),
                is_chat: start.place() == Some(&Workplace::Chat),
                has_declined: start.has_declined(),
                has_trusted: start.has_trusted(),
                model: self.model.clone(),
            }
        });
        let draft = self.editor.read(cx).draft();
        let is_sent = |order: &PromptId| draft.sent().iter().any(|outgoing| outgoing.id == *order);
        let orders = self.orders.iter().copied().filter(is_sent).collect();
        let later = self.outbox.iter().filter(|it| it.when == When::Later);
        (!self.is_restoring).then(|| Saved {
            session: self.key.clone(),
            chat: self.chat.clone(),
            draft,
            later: later.map(|sending| sending.id).collect(),
            outbox: self.outbox.saved(),
            orders,
            start,
        })
    }

    /// Brings back what the user was writing. Prompts that were on their way are sent again.
    pub fn restore(&mut self, saved: Saved, cx: &mut Context<Self>) {
        self.orders = saved.orders;
        if let (Some(start), Some(saved)) = (&self.start, saved.start) {
            start.update(cx, |start, cx| start.restore(&saved, cx));
            self.model = saved.model;
            self.look_for_obstacles(cx);
        }
        let (mut draft, later, outbox) = (saved.draft, saved.later, saved.outbox);
        let folder = cx
            .try_global::<Store>()
            .map(|store| store.folder().to_owned());
        let Some(folder) = folder.filter(|_| draft.images().next().is_some()) else {
            return self.restore_draft(draft, &later, outbox, cx);
        };
        self.is_restoring = true;
        let read = cx.background_spawn(async move {
            store::load_images(&folder, &mut draft);
            draft
        });
        cx.spawn(async move |this, cx| {
            let draft = read.await;
            let _ = this.update(cx, |this, cx| {
                this.is_restoring = false;
                this.restore_draft(draft, &later, outbox, cx);
            });
        })
        .detach();
    }

    fn restore_draft(
        &mut self,
        draft: Draft,
        later: &[PromptId],
        outbox: Vec<OnItsWay>,
        cx: &mut Context<Self>,
    ) {
        let packed = Packed::from_draft(&draft, later, outbox, &self.orders);
        self.outbox.restore(packed);
        // It sends the same prompts once more.
        self.editor
            .update(cx, |editor, cx| editor.restore(draft, cx));
        self.outbox_changed(cx);
        self.word_later(cx);
        self.save_soon(cx);
        if self.is_gone() {
            // Until now, this couldn't start over.
            self.has_gone(cx);
        }
        // What the editor sends again comes first.
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = this.update(cx, |this, cx| this.look_for_the_end(cx));
        });
    }
}

/// How it looks.
impl Pane {
    /// Why there's nothing to see, and what the user can do.
    fn empty(&self, cx: &mut Context<Self>) -> Option<Div> {
        let entry = self.hosts.read(cx).entry(&self.key);
        let damage = entry.and_then(|entry| entry.damage.clone());
        let damage = damage.map(|why| {
            let text = format!("This session can't be opened. {why} Its file is still there.");
            SharedString::from(text)
        });
        let may_work = damage.is_none() && matches!(self.trouble, Some(Trouble::NotShown(_)));
        let again = may_work.then(|| {
            Button::new("again")
                .small()
                .outline()
                .label("Try again")
                .on_click(cx.listener(|this, _, _, cx| this.try_again(cx)))
        });
        // Somebody may have deleted it elsewhere while the user was writing here.
        let has_text = damage.is_none() && self.is_gone() && !self.is_blank(cx);
        let over = has_text.then(|| {
            Button::new("start-over")
                .small()
                .outline()
                .label("Take my text to a new session")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.start_over(window, cx);
                    this.focus(window, cx);
                }))
        });
        let trouble = damage.or_else(|| self.trouble.as_ref().map(Trouble::text));
        let is_slow = self.opened.elapsed() >= PATIENCE;
        let text = trouble.or_else(|| match self.host(cx).is_connected() {
            true => is_slow.then(|| "Loading…".into()),
            false => is_slow.then(|| {
                let host = self.host(cx).place().unwrap_or("the host");
                format!("You'll see this session as soon as {host} is there.").into()
            }),
        })?;
        Some(
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(cx.space(0.9))
                .p(cx.space(2.0))
                .text_color(cx.quiet())
                .child(div().max_w(cx.space(30.0)).child(text))
                .children(again)
                .children(over),
        )
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(start) = &self.start {
            return start.clone().into_any_element();
        }
        match &self.transcript {
            Some(transcript) if self.trouble.is_none() => transcript.clone().into_any_element(),
            _ => self.empty(cx).unwrap_or_else(div).into_any_element(),
        }
    }
}

/// Files that are dropped next to the text. The editor takes those that are dropped into it.
impl Pane {
    fn files_moved(&mut self, event: &DragMoveEvent<ExternalPaths>, cx: &App) {
        let is_here = event.bounds.contains(&event.event.position);
        self.dropping = is_here.then(|| event.drag(cx).clone());
    }

    /// GPUI's own `on_drop` ignores files if the last thing that the user did was typing.
    fn drop_area(cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if event.button != MouseButton::Left || phase != DispatchPhase::Capture {
                        return;
                    }
                    let is_here = hitbox.is_hovered_at(event.position, window);
                    this.update(cx, |this, cx| {
                        let files = this.dropping.take();
                        let is_ours = is_here && !this.editor.read(cx).is_dropping();
                        if let Some(files) = files.filter(|_| is_ours) {
                            this.take_files(files.paths(), window, cx);
                        }
                    });
                });
            },
        )
        .absolute()
        .size_full()
    }
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus.is_focused(window) && self.focus_handle(cx) != self.focus {
            cx.defer_in(window, |this, window, cx| {
                // A key that came just then may have led somewhere else, such as to the search.
                if this.focus.is_focused(window) {
                    this.focus(window, cx);
                }
            });
        }
        let body = self.body(cx);
        let can_write = self.can_write(cx);
        let prompt = match can_write {
            true => Some(self.composer(window, cx)),
            false => self.only_watched(cx),
        };
        let below = prompt.map(|prompt| {
            div()
                .w_full()
                .flex()
                .justify_center()
                .px(cx.space(1.5))
                .pb(cx.space(0.7))
                .child(
                    div()
                        .w_full()
                        .max_w(cx.space(WIDEST))
                        .flex()
                        .flex_col()
                        .children(self.notes(cx))
                        .children(self.in_background(window, cx))
                        .children(self.waiting_prompts(window, cx))
                        .child(prompt)
                        .child(self.status_line(cx)),
                )
        });
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .key_context(match can_write {
                true => commands::CHAT,
                false => commands::READ_ONLY,
            })
            .on_action(cx.listener(|this, _: &commands::Interrupt, window, cx| {
                this.interrupt(window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::Leave, window, cx| {
                if !this.stop_finding(window, cx) {
                    cx.propagate();
                }
            }))
            // The conversation itself would only let go of what's selected.
            .capture_action(cx.listener(|this, _: &transcript_view::Leave, window, cx| {
                if this.stop_finding(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_drag_move(cx.listener(|this, event, _, cx| this.files_moved(event, cx)))
            .on_file_drop_exit(cx.listener(|this, _, _, _| this.dropping = None))
            .child(Self::drop_area(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(body)
                    .children(self.finder(cx)),
            )
            .children(below)
    }
}
