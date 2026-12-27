//! A session: the conversation, the prompts that wait, and the editor for the next one.
//!
//! Each chat of a session has a pane of its own. Panes of sessions that were open lately stay, so
//! going back to them takes no time.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use ahp_types::{
    common::Uri,
    state::{ChatState, ModelSelection, PendingMessage, PendingMessageKind},
};
use futures_util::future::select;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, Entity, EventEmitter, ExternalPaths,
    FocusHandle, Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Task, Window, div,
};
use kedge_core::id::PromptId;
use kedge_editor::{Editor, Outgoing};
use kedge_link::{client::Failure, extension::SessionExtra};
use kedge_transcript::{
    document::Position,
    view::{Scrolled, Transcript},
    want::Want,
};
use tokio::sync::mpsc::unbounded_channel;

use super::{
    commands,
    hosts::{Changed, Hosts},
    look::Look as _,
    start::{self, Start},
};
use crate::{
    host::{self, Host, News, Skill},
    key::SessionKey,
    message,
    note::Note,
    settings::Settings,
    store::{self, Saved, Store},
    work::When,
};

mod composer;
mod models;
mod notes;
mod suggest;
mod waiting;

/// How many turns come at first. The transcript asks for older ones when the user gets there.
const TURNS: u32 = 10;

/// Whatever takes longer than this needs a word. If it's faster, a word would only flicker.
const PATIENCE: Duration = Duration::from_millis(400);

/// How long the second Escape can take.
const INTERRUPT: Duration = Duration::from_secs(2);

/// How old the saved draft can be. With the time that the disk needs, it's less than a second.
const SAVE_AFTER: Duration = Duration::from_millis(300);

/// A prompt goes out after this, even if it isn't on the disk yet.
const LONGEST_SAVE: Duration = Duration::from_secs(1);

/// Lines of text get hard to read if they're longer, as a multiple of the font's size. It's the
/// same in the transcript.
const WIDEST: f32 = 54.0;

pub enum Event {
    /// The list may have to show it in another way.
    Changed,
    /// The session exists now.
    Started,
    /// The user is at another place in the chat.
    Scrolled,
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
    /// Where the user was the last time, until the chat is there.
    place: Option<Position>,
    pub editor: Entity<Editor>,
    /// When the next prompt that the user sends should reach the agent.
    when: When,
    /// Prompts that the host doesn't have yet.
    sending: Vec<Sending>,
    /// Those of them that the agent should get when it's done.
    later: Vec<PromptId>,
    waiting: waiting::Waiting,
    models: models::Models,
    /// The model that the user has chosen for a session that doesn't exist yet.
    model: Option<ModelSelection>,
    /// The turn that the user has just stopped.
    stopping: Option<String>,
    /// The user has pressed Escape once. As long as this waits, the second time stops the agent.
    interrupting: Option<Task<()>>,
    /// Why there's nothing to see.
    trouble: Option<SharedString>,
    opened: Instant,
    /// Something that the user wanted didn't work.
    problem: Option<SharedString>,
    /// Notes that the user doesn't want to see any more.
    hidden: Vec<Note>,
    /// Whether the folder is trusted, as long as the user has neither said it nor sent anything.
    trust: Option<Note>,
    placeholder: &'static str,
    home: Option<PathBuf>,
    /// Looks for files.
    looking: Task<()>,
    /// See [`Self::set_known_skills`].
    known_skills: Vec<Skill>,
    /// The skills that the editor knows.
    commands: Vec<String>,
    /// The beginning of what the user is writing, as it was saved last.
    line: SharedString,
    saving: Option<Task<()>>,
    /// The draft is still being read. Until it's here, nothing may take its place on the disk.
    is_restoring: bool,
    _subscriptions: Vec<Subscription>,
}

struct Sending {
    id: PromptId,
    line: SharedString,
    since: Instant,
    when: When,
    /// Why it takes a while.
    problem: Option<SharedString>,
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
        let pane = Self::new(hosts, key, chat, None, window, cx);
        pane.follow(cx);
        pane
    }

    /// A session that comes into being with its first prompt.
    pub fn start(
        hosts: Entity<Hosts>,
        key: SessionKey,
        folder: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let host = key.host.clone();
        let start = cx.new(|cx| Start::new(hosts.clone(), host, folder, window, cx));
        let chat = key.chat();
        let mut pane = Self::new(hosts, key, chat, Some(start.clone()), window, cx);
        let heard = cx.subscribe_in(&start, window, |this, _, event, window, cx| {
            this.look_for_obstacles(cx);
            let start = this.start.as_ref();
            let is_ready = start.is_some_and(|start| start.read(cx).obstacle(cx).is_none());
            if let (start::Event::Chosen, true) = (event, is_ready) {
                window.focus(&this.editor.focus_handle(cx), cx);
            }
            this.save_soon(cx);
            cx.emit(Event::Changed);
            cx.notify();
        });
        pane._subscriptions.push(heard);
        pane.look_for_obstacles(cx);
        pane
    }

    fn new(
        hosts: Entity<Hosts>,
        key: SessionKey,
        chat: Uri,
        start: Option<Entity<Start>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| Editor::new(window, cx));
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
            start,
            transcript: None,
            place: None,
            editor,
            when: When::Now,
            sending: Vec::new(),
            later: Vec::new(),
            waiting: waiting::Waiting::new(cx),
            models: models::Models::default(),
            model: None,
            stopping: None,
            interrupting: None,
            trouble: None,
            opened: Instant::now(),
            problem: None,
            hidden: Vec::new(),
            trust: None,
            placeholder: "",
            home: std::env::home_dir(),
            looking: Task::ready(()),
            known_skills: Vec::new(),
            commands: Vec::new(),
            line: SharedString::default(),
            saving: None,
            is_restoring: false,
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

    /// Where the user was, before the chat is there.
    pub fn go_to(&mut self, place: Option<Position>) {
        self.place = place;
    }

    /// Where the user is in the chat, or that it's the end. `None` if there's no chat yet.
    pub fn place(&self, cx: &App) -> Option<Option<Position>> {
        let transcript = self.transcript.as_ref()?;
        Some(transcript.read(cx).position())
    }

    pub fn is_new(&self) -> bool {
        self.start.is_some()
    }

    /// Whether the user has written nothing yet.
    pub fn is_blank(&self, cx: &App) -> bool {
        self.sending.is_empty() && self.editor.read(cx).is_empty()
    }

    /// Whether nothing gets lost if this isn't here any more.
    pub fn can_close(&self, cx: &App) -> bool {
        self.is_blank(cx) && self.editor.read(cx).changing().is_none()
    }

    pub fn title(&self, cx: &App) -> SharedString {
        if self.start.is_some() {
            let line = self
                .sending
                .first()
                .map_or(&self.line, |sending| &sending.line);
            return match line.is_empty() {
                true => "New session".into(),
                false => line.clone(),
            };
        }
        let title = self
            .hosts
            .read(cx)
            .entry(&self.key)
            .map(|entry| &entry.title);
        let title = title.or_else(|| Some(&self.host(cx).session(&self.key.session)?.title));
        let title = title.filter(|title| !title.is_empty());
        title.map_or("New session".into(), |title| title.clone().into())
    }

    /// Where keys go when the user comes here.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        match &self.start {
            Some(start) if start.read(cx).folder().is_none() => {
                let start = start.clone();
                start.update(cx, |start, cx| start.focus(window, cx));
            }
            _ => window.focus(&self.focus_handle(cx), cx),
        }
    }

    /// Where the agent works, or will work.
    pub fn folder(&self, cx: &App) -> Option<PathBuf> {
        if let Some(start) = &self.start {
            return start.read(cx).folder().map(PathBuf::from);
        }
        let entry = self.hosts.read(cx).entry(&self.key)?;
        entry.folder.clone()
    }

    /// Whether there's a prompt. The user doesn't have to wait for the chat before writing one.
    pub fn can_write(&self, cx: &App) -> bool {
        if self.start.is_some() {
            return true;
        }
        let entry = self.hosts.read(cx).entry(&self.key);
        let is_damaged = entry.is_some_and(|entry| entry.damage.is_some());
        match self.state(cx) {
            _ if self.trouble.is_some() || is_damaged => false,
            Some(chat) => !host::is_read_only(chat.interactivity.as_ref()),
            None => self.chat == self.key.chat(),
        }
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

    /// Whether the agent waits for an answer.
    pub fn is_asking(&self, cx: &App) -> bool {
        self.state(cx).is_some_and(host::is_asking)
    }

    /// Asks the host for everything about the session, and for what changes in it.
    fn follow(&self, cx: &mut Context<Self>) {
        let link = self.host(cx).link.clone();
        let channels = [
            (self.key.session.clone(), None),
            (self.chat.clone(), Some(TURNS)),
        ];
        cx.spawn(async move |this, cx| {
            for (channel, turns) in channels {
                if let Err(problem) = link.subscribe(&channel, turns).await {
                    let _ = this.update(cx, |this, cx| {
                        this.trouble = Some(problem.to_string().into());
                        cx.notify();
                    });
                    return;
                }
            }
        })
        .detach();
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
                self.ask_for_trust(cx);
                self.look_for_obstacles(cx);
                self.tell_skills(cx);
                cx.notify();
            }
            News::Gone(channel) if *channel == self.chat || *channel == self.key.session => {
                self.trouble = Some("This session doesn't exist any more.".into());
                self.transcript = None;
                cx.notify();
            }
            News::Models => {
                self.tell_models(cx);
                cx.notify();
            }
            News::Connection => cx.notify(),
            News::About => {
                self.look_for_obstacles(cx);
                cx.notify();
            }
            _ => {}
        }
    }

    fn chat_opened(&mut self, cx: &mut Context<Self>) {
        self.trouble = None;
        self.look_at_chat(cx);
        if self.start.take().is_some() {
            cx.emit(Event::Started);
        }
        self.look_for_obstacles(cx);
        cx.notify();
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
            transcript.update(cx, |transcript, cx| transcript.changed(cx));
            return self.chat_changed(cx);
        }
        let Some(document) = document else { return };
        let hosts = self.hosts.clone();
        let source = Rc::new(move |cx: &App, show: &mut dyn FnMut(&ChatState)| {
            if let Some(chat) = hosts.read(cx).get(&host).chat(&chat) {
                show(chat);
            }
        });
        let place = self.place.take();
        let transcript = cx.new(|cx| {
            let mut transcript = Transcript::new(document, source, cx);
            transcript.set_shows_stop(false, cx);
            if let Some(place) = place {
                transcript.go_to(place, cx);
            }
            transcript
        });
        let wants = cx.subscribe(&transcript, |this, _, want: &Want, cx| {
            this.carry_out(want.clone(), cx);
        });
        let moves = cx.subscribe(&transcript, |_, _, _: &Scrolled, cx| {
            cx.emit(Event::Scrolled);
        });
        self._subscriptions.extend([wants, moves]);
        self.transcript = Some(transcript);
        self.tell_models(cx);
        self.chat_changed(cx);
        self.learn_earlier_prompts(cx);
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
        // The user may be changing a prompt that the agent has just got.
        if let Some(chat) = self.state(cx) {
            let waiting = chat.queued_messages.iter().flatten();
            let waiting = waiting.map(|waiting| waiting.id.clone()).collect();
            self.editor
                .update(cx, |editor, cx| editor.set_waiting(waiting, cx));
        }
    }

    fn look_for_obstacles(&mut self, cx: &mut Context<Self>) {
        let obstacle = match &self.start {
            Some(start) => start.read(cx).obstacle(cx),
            None => self.all_notes(cx).iter().find_map(Note::obstacle),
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
        let mut waiting = self.state(cx)?.queued_messages.iter().flatten();
        waiting.find(|waiting| waiting.id == id)
    }
}

/// What the user wants.
impl Pane {
    fn editor_changed(
        &mut self,
        _: Entity<Editor>,
        event: &kedge_editor::Event,
        cx: &mut Context<Self>,
    ) {
        match event {
            kedge_editor::Event::Changed => self.save_soon(cx),
            kedge_editor::Event::Send(outgoing) => self.send(outgoing.clone(), cx),
            kedge_editor::Event::Query(query) => self.look_for(query, cx),
            kedge_editor::Event::Kept(_) => {}
        }
        cx.notify();
    }

    /// Sends what's in the editor.
    pub fn send_prompt(&mut self, when: When, cx: &mut Context<Self>) {
        self.when = when;
        self.editor.update(cx, |editor, cx| editor.send(cx));
        // It doesn't always send something. For example, the user may have to look at it first.
        // Then this doesn't count for the next prompt.
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = this.update(cx, |this, cx| {
                if !this.editor.read(cx).is_leaving() {
                    this.when = When::default();
                }
            });
        });
    }

    fn send(&mut self, outgoing: Outgoing, cx: &mut Context<Self>) {
        self.problem = None;
        if let Some(trust) = self.trust.take() {
            self.hidden.push(trust);
        }
        let id = outgoing.id;
        // It may be from before the app was closed.
        let when = match self.later.contains(&id) {
            true => When::Later,
            false => std::mem::take(&mut self.when),
        };
        if when == When::Later && !self.later.contains(&id) {
            self.later.push(id);
        }
        if outgoing.replaces.is_none() {
            self.sending.push(Sending {
                id,
                line: message::line(&outgoing.prompt).into(),
                since: Instant::now(),
                when,
                problem: None,
            });
            if let Some(transcript) = &self.transcript {
                transcript.update(cx, |transcript, cx| transcript.go_to_end(cx));
            }
            self.word_later(cx);
        }
        // It's saved before it's sent. But if the disk is full, that's no reason to keep it here.
        self.save(cx);
        let written = cx.try_global::<Store>().map(Store::written);
        let patience = cx.background_executor().timer(LONGEST_SAVE);
        let (trouble, mut troubles) = unbounded_channel();
        cx.spawn(async move |this, cx| {
            while let Some(problem) = troubles.recv().await {
                let _ = this.update(cx, |this, cx| {
                    let mut sending = this.sending.iter_mut();
                    if let Some(sending) = sending.find(|it| it.id == id) {
                        sending.problem = Some(SharedString::from(problem));
                        cx.notify();
                    }
                });
            }
        })
        .detach();

        let link = self.host(cx).link.clone();
        let (session, chat) = (self.key.session.clone(), self.chat.clone());
        // The first prompt brings the session into being.
        let start = self.start.as_ref().and_then(|start| {
            let start = start.read(cx);
            Some((start.folder()?.to_owned(), start.has_trusted()))
        });
        let model = self.model.clone().filter(|_| self.start.is_some());
        let replaced = outgoing.replaces.as_ref().map(|waiting| {
            let old = self.find_waiting(waiting, cx);
            let when = old.map_or(When::Later, |old| When::of(old.kind));
            let kept = old
                .map(|old| message::kept(&old.message))
                .unwrap_or_default();
            (waiting.clone(), when, kept)
        });
        let done = cx.background_spawn(async move {
            if let Some(written) = written {
                select(written, patience).await;
            }
            if let Some((folder, is_trusted)) = start {
                if is_trusted {
                    link.trust(&folder, true).await?;
                }
                link.create(&session, &folder).await?;
                link.subscribe(&session, None).await?;
                link.subscribe(&chat, Some(TURNS)).await?;
            }
            let prompt = &outgoing.prompt;
            match replaced {
                None => {
                    let prompt = message::message(prompt, model, Vec::new());
                    let trouble = |problem| drop(trouble.send(problem));
                    link.prompt(&chat, &id.to_string(), prompt, when, trouble)
                        .await
                }
                Some((waiting, when, _)) if prompt.is_empty() => {
                    link.remove_waiting(&chat, &waiting, when).await
                }
                Some((waiting, when, kept)) => {
                    let prompt = message::message(prompt, None, kept);
                    link.change_waiting(&chat, &waiting, prompt, when).await
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let done = done.await;
            let _ = this.update(cx, |this, cx| this.sent(id, done, cx));
        })
        .detach();
    }

    fn sent(&mut self, id: PromptId, done: Result<(), Failure>, cx: &mut Context<Self>) {
        // Nobody knows whether the host has it. So it stays in the draft, and the app sends it again
        // after a restart. The host counts it once.
        if let Err(problem @ (Failure::Closed | Failure::Strange(_))) = done {
            let mut sending = self.sending.iter_mut();
            if let Some(sending) = sending.find(|sending| sending.id == id) {
                let text = format!("{problem} Kedge sends it again when it's started again.");
                sending.problem = Some(text.into());
            }
            return cx.notify();
        }
        self.sending.retain(|sending| sending.id != id);
        self.later.retain(|later| *later != id);
        self.editor.update(cx, |editor, cx| match done {
            Ok(()) => editor.arrived(id, cx),
            Err(problem) => editor.failed(id, problem.to_string(), cx),
        });
        self.save(cx);
        cx.notify();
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
            Want::Open(target) => {
                let this = cx.weak_entity();
                let missing = move |path: &Path, cx: &mut App| {
                    let problem = format!("{} isn't there.", path.display());
                    let _ = this.update(cx, |this, cx| {
                        this.problem = Some(problem.into());
                        cx.notify();
                    });
                };
                super::files::open(target, self.folder(cx), missing, cx);
            }
            want => {
                let action = want.action();
                let cursor = match &want {
                    Want::LoadOlder { cursor } => Some(cursor.clone()),
                    _ => None,
                };
                let done = cx.background_spawn(async move {
                    match (action, cursor) {
                        (Some(action), _) => link.dispatch(&chat, &action).await.map(drop),
                        (None, Some(cursor)) => link.load_older(&chat, &cursor).await,
                        (None, None) => link.sign_in(None).await,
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

    /// People press Escape for many reasons. So the first time only says what the second one does.
    fn interrupt(&mut self, cx: &mut Context<Self>) {
        if self.turn(cx).is_none() || self.stopping.is_some() {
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

    /// Stops the agent.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.interrupting = None;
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
    fn try_to<F>(&mut self, work: F, cx: &mut Context<Self>)
    where
        F: Future<Output = Result<(), Failure>> + Send + 'static,
    {
        self.problem = None;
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
        cx.notify();
    }

    pub fn archive(&mut self, is_archived: bool, cx: &mut Context<Self>) {
        let (link, session) = (self.host(cx).link.clone(), self.key.session.clone());
        self.try_to(async move { link.archive(&session, is_archived).await }, cx);
    }

    pub fn rename(&mut self, title: String, cx: &mut Context<Self>) {
        let (link, session) = (self.host(cx).link.clone(), self.key.session.clone());
        self.try_to(async move { link.rename(&session, &title).await }, cx);
    }

    /// Nobody can bring it back, so ask first. If there are several chats, only one of them has to
    /// tell the host.
    pub fn delete(&mut self, tells_host: bool, cx: &mut Context<Self>) {
        // From now on, there's nothing to save.
        self.is_restoring = true;
        if let Some(store) = cx.try_global::<Store>() {
            store.remove_draft(&self.key, &self.chat);
        }
        if self.start.is_none() && tells_host {
            let (link, session) = (self.host(cx).link.clone(), self.key.session.clone());
            self.try_to(async move { link.delete(&session).await }, cx);
        }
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
        if self.is_restoring {
            return;
        }
        let draft = self.editor.read(cx).draft();
        let line = message::line(draft.prompt());
        if *self.line != *line {
            self.line = line.into();
            cx.emit(Event::Changed);
            cx.notify();
        }
        let start = self.start.as_ref().map(|start| {
            let start = start.read(cx);
            store::Start {
                folder: start.folder().map(PathBuf::from),
                has_declined: start.has_declined(),
                model: self.model.clone(),
            }
        });
        if let Some(store) = cx.try_global::<Store>() {
            store.save_draft(Saved {
                session: self.key.clone(),
                chat: self.chat.clone(),
                draft,
                later: self.later.clone(),
                start,
            });
        }
    }

    /// Brings back what the user was writing. Prompts that were on their way are sent again.
    pub fn restore(&mut self, saved: Saved, cx: &mut Context<Self>) {
        self.later = saved.later;
        if let (Some(start), Some(saved)) = (&self.start, saved.start) {
            self.model = saved.model;
            start.update(cx, |start, cx| start.restore(saved.has_declined, cx));
            self.look_for_obstacles(cx);
        }
        let mut draft = saved.draft;
        let folder = cx
            .try_global::<Store>()
            .map(|store| store.folder().to_owned());
        let Some(folder) = folder.filter(|_| draft.images().next().is_some()) else {
            self.editor
                .update(cx, |editor, cx| editor.restore(draft, cx));
            return self.save_soon(cx);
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
                this.editor
                    .update(cx, |editor, cx| editor.restore(draft, cx));
                this.save_soon(cx);
            });
        })
        .detach();
    }
}

/// How it looks.
impl Pane {
    fn empty(&self, cx: &App) -> Option<Div> {
        let entry = self.hosts.read(cx).entry(&self.key);
        let damage = entry.and_then(|entry| entry.damage.clone());
        let damage = damage.map(|why| {
            let text = format!("This session can't be opened. {why} Its file is still there.");
            text.into()
        });
        let trouble = damage.or_else(|| self.trouble.clone());
        let is_slow = self.opened.elapsed() >= PATIENCE;
        let text = trouble.or_else(|| match self.host(cx).is_connected() {
            true => is_slow.then(|| "Loading…".into()),
            false => {
                is_slow.then(|| "You'll see this session as soon as the host is there.".into())
            }
        })?;
        Some(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(cx.space(2.0))
                .text_color(cx.quiet())
                .child(div().max_w(cx.space(30.0)).child(text)),
        )
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(start) = &self.start {
            let start = div().w_full().max_w(cx.space(WIDEST)).child(start.clone());
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .px(cx.space(1.5))
                .child(start)
                .into_any_element();
        }
        match &self.transcript {
            Some(transcript) if self.trouble.is_none() => transcript.clone().into_any_element(),
            _ => self.empty(cx).unwrap_or_else(div).into_any_element(),
        }
    }
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus.is_focused(window) && self.focus_handle(cx) != self.focus {
            cx.defer_in(window, |this, window, cx| this.focus(window, cx));
        }
        let body = self.body(cx);
        let can_write = self.can_write(cx);
        let below = can_write.then(|| {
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
                        .children(self.waiting_prompts(window, cx))
                        .child(self.composer(window, cx))
                        .child(self.status_line(cx)),
                )
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .key_context(match can_write {
                true => commands::CHAT,
                false => commands::READ_ONLY,
            })
            .on_action(cx.listener(|this, _: &commands::Interrupt, _, cx| this.interrupt(cx)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.take_files(paths.paths(), window, cx);
            }))
            .child(div().flex_1().min_h_0().child(body))
            .children(below)
    }
}
