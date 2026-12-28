//! Prompts that the host doesn't have yet.
//!
//! They go out one after the other, because one may build on the one before. Until the host has a
//! prompt, it's in the saved draft, so it survives the end of the app. The host counts each of them
//! once. So if nobody knows whether one has arrived, it can go out again.
//!
//! Another device can be away for hours. So the user can change these prompts and take them back,
//! like those that wait at the host.

use std::{
    ops::Deref,
    sync::Arc,
    time::{Duration, Instant},
};

use ahp_types::{
    errors::ahp_error_codes::{NOT_FOUND, SESSION_NOT_FOUND},
    state::ChatState,
};
use futures_util::{
    FutureExt as _,
    future::{Shared, select},
};
use gpui_kit::{App, AppContext as _, Context, SharedString, Task};
use kedge_core::id::PromptId;
use kedge_editor::{Draft, Outgoing, Prompt};
use kedge_link::client::Failure;
use kedge_panels::commands::Order;
use tokio::sync::{mpsc::unbounded_channel, oneshot};

use super::{Event, PATIENCE, Pane, TURNS};
use crate::{
    message,
    store::{OnItsWay, Store, What},
    work::{When, insist, obstacle_in},
};

/// A prompt goes out after this, even if it isn't on the disk yet.
const LONGEST_SAVE: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct Outbox {
    prompts: Vec<Sending>,
    /// Takes the first one to the host.
    delivery: Option<Delivery>,
    /// The one before was given up, and this says when it's really over.
    before: Option<End>,
    /// The host has these, but maybe the chat doesn't show them yet.
    arrived: Vec<String>,
}

/// It's given up when this is gone.
struct Delivery {
    id: PromptId,
    end: End,
    _task: Task<()>,
}

/// Nothing goes to the host any more when this is ready.
type End = Shared<oneshot::Receiver<()>>;

/// A prompt on its way to the host.
pub struct Sending {
    about: OnItsWay,
    pub prompt: Arc<Prompt>,
    pub line: SharedString,
    since: Instant,
    /// Why it takes a while.
    pub problem: Option<SharedString>,
    /// Maybe the host has it, and only its answer is missing.
    may_be_there: bool,
    /// Nobody will say any more whether the host has it, so it only goes out again after a restart.
    pub is_stuck: bool,
    /// What it wants from an extension. Then it isn't for the agent, and the host never hears of it
    /// as a prompt. The session just has to be there before the command runs.
    order: Option<Order>,
}

impl Deref for Sending {
    type Target = OnItsWay;

    fn deref(&self) -> &OnItsWay {
        &self.about
    }
}

impl Sending {
    fn new(about: OnItsWay, prompt: Prompt) -> Self {
        Self {
            about,
            line: message::line(&prompt).into(),
            prompt: prompt.into(),
            since: Instant::now(),
            problem: None,
            may_be_there: false,
            is_stuck: false,
            order: None,
        }
    }

    /// Whether it needs a word by now.
    pub fn is_slow(&self) -> bool {
        self.since.elapsed() >= PATIENCE
    }

    pub fn is_removal(&self) -> bool {
        self.what == What::Remove
    }
}

/// Why the host doesn't have a prompt.
enum NotSent {
    /// Nobody knows whether it has it.
    Unknown(String),
    NoSession(String),
    Refused(String),
}

impl NotSent {
    /// For the user.
    fn text(&self) -> &str {
        let (Self::Unknown(text) | Self::NoSession(text) | Self::Refused(text)) = self;
        text
    }
}

impl From<Failure> for NotSent {
    fn from(failure: Failure) -> Self {
        let text = failure.to_string();
        match failure {
            Failure::Closed | Failure::Strange(_) => Self::Unknown(text),
            _ if matches!(failure.code(), Some(NOT_FOUND | SESSION_NOT_FOUND)) => {
                Self::NoSession(text)
            }
            _ => Self::Refused(text),
        }
    }
}

impl Outbox {
    pub fn is_empty(&self) -> bool {
        self.prompts.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Sending> {
        self.prompts.iter()
    }

    pub fn find(&self, name: &str) -> Option<&Sending> {
        self.prompts.iter().find(|sending| sending.name == name)
    }

    /// Whether the host has never heard of this one.
    pub fn is_only_here(&self, name: &str) -> bool {
        let is_new = |sending: &Sending| sending.what == What::New && !sending.may_be_there;
        self.find(name).is_some_and(is_new)
    }

    /// The user wants to change this one, so it shouldn't go out now. With a connection, it's too
    /// late for that. Returns what it says, or nothing if it isn't here.
    pub fn hold(&mut self, name: &str, is_connected: bool) -> Option<Prompt> {
        let sending = self.prompts.iter().find(|sending| sending.name == name);
        let sending = sending.filter(|sending| !sending.is_removal())?;
        let is_it = |delivery: &mut Delivery| delivery.id == sending.id && !is_connected;
        if let Some(delivery) = self.delivery.take_if(is_it) {
            self.before = Some(delivery.end);
        }
        Some(Prompt::clone(&sending.prompt))
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.prompts.iter().position(|sending| sending.name == name)
    }

    fn get_mut(&mut self, id: PromptId) -> Option<&mut Sending> {
        self.prompts.iter_mut().find(|sending| sending.id == id)
    }

    /// Whether the host may have any of them.
    pub fn may_be_there(&self) -> bool {
        self.prompts.iter().any(|sending| sending.may_be_there)
    }

    /// Whatever is on its way may be there from now on.
    pub fn connected(&mut self) {
        let id = self.delivery.as_ref().map(|delivery| delivery.id);
        if let Some(sending) = id.and_then(|id| self.get_mut(id)) {
            sending.may_be_there = sending.order.is_none();
        }
    }

    /// For the disk. Commands aren't in there, see [`Self::restore`].
    pub fn saved(&self) -> Vec<OnItsWay> {
        let prompts = self.prompts.iter();
        let prompts = prompts.filter(|sending| sending.order.is_none());
        prompts.map(|sending| sending.about.clone()).collect()
    }

    pub fn later(&self) -> Vec<PromptId> {
        let prompts = self.prompts.iter();
        let later = prompts.filter(|sending| sending.when == When::Later);
        later.map(|sending| sending.id).collect()
    }

    /// What was on its way before the app was closed goes out again, in the same order. Only the
    /// `orders` don't: nobody knows whether these commands have run.
    pub fn restore(
        &mut self,
        draft: &Draft,
        later: &[PromptId],
        saved: Vec<OnItsWay>,
        orders: &[PromptId],
    ) {
        let sent = draft.sent().iter();
        let mut sent: Vec<&Outgoing> = sent.filter(|it| !orders.contains(&it.id)).collect();
        for about in saved {
            let index = sent.iter().position(|outgoing| outgoing.id == about.id);
            let prompt = index.map(|index| sent.remove(index).prompt.clone());
            let prompt = prompt.or_else(|| (about.what == What::Remove).then(Prompt::default));
            self.prompts
                .extend(prompt.map(|prompt| Sending::new(about, prompt)));
        }
        // An older version of Kedge has only saved these.
        let others = sent.into_iter().map(|outgoing| {
            let when = match later.contains(&outgoing.id) {
                true => When::Later,
                false => When::Now,
            };
            Sending::new(describe(outgoing, when), outgoing.prompt.clone())
        });
        self.prompts.extend(others);
        for sending in &mut self.prompts {
            sending.may_be_there = true;
        }
    }

    /// Ends everything. What was on its way has come to an end when the result is ready.
    pub fn close(&mut self) -> impl Future<Output = ()> + Send + use<> {
        self.prompts.clear();
        let end = self.delivery.take().map(|delivery| delivery.end);
        let end = end.or_else(|| self.before.take());
        async move {
            if let Some(end) = end {
                let _ = end.await;
            }
        }
    }

    /// Takes a prompt out, and gives up bringing it to the host.
    fn withdraw(&mut self, index: usize) -> Sending {
        let sending = self.prompts.remove(index);
        let is_it = |delivery: &mut Delivery| delivery.id == sending.id;
        if let Some(delivery) = self.delivery.take_if(is_it) {
            self.before = Some(delivery.end);
        }
        sending
    }
}

fn describe(outgoing: &Outgoing, when: When) -> OnItsWay {
    let name = outgoing.replaces.clone();
    OnItsWay {
        id: outgoing.id,
        what: match &name {
            None => What::New,
            Some(_) if outgoing.prompt.is_empty() => What::Remove,
            Some(_) => What::Change,
        },
        name: name.unwrap_or_else(|| outgoing.id.to_string()),
        when,
        model: None,
        kept: Vec::new(),
    }
}

/// Whether the chat shows this prompt, in a turn or among those that wait.
fn has(chat: &ChatState, name: &str) -> bool {
    let running = chat.active_turn.as_ref();
    let mut waiting = chat.queued_messages.iter().flatten();
    running.is_some_and(|turn| turn.id == name)
        || waiting.any(|waiting| waiting.id == name)
        || chat.turns.iter().any(|turn| turn.id == name)
}

impl Pane {
    pub(super) fn send(&mut self, outgoing: Outgoing, cx: &mut Context<Self>) {
        if self.outbox.get_mut(outgoing.id).is_some() {
            // It's from before the app was closed, and it's on its way again.
            return;
        }
        let Ok(order) = self.find_order(&outgoing, cx) else {
            return;
        };
        self.problem = None;
        if order.is_none()
            && let Some(trust) = self.trust.take()
        {
            self.hidden.push(trust);
        }
        let wish = self.when.take();
        let mut about = describe(&outgoing, wish.unwrap_or_default());
        // The one that it takes the place of may still be here, or the host has it.
        if let Some(old) = self.outbox.find(&about.name) {
            about = OnItsWay {
                when: wish.unwrap_or(old.when),
                model: old.model.clone(),
                kept: old.kept.clone(),
                ..about
            };
        } else if let Some(old) = self.find_waiting(&about.name, cx) {
            let when = When::of(old.kind);
            about = OnItsWay {
                // Whoever removes it has to say how it was waiting.
                when: wish.filter(|_| about.what == What::Change).unwrap_or(when),
                model: old.message.model.clone(),
                kept: message::kept(&old.message),
                ..about
            };
        } else if self.start.is_some() {
            about.model = self.model.clone();
        }
        if let (Some(transcript), What::New, None) = (&self.transcript, about.what, &order) {
            transcript.update(cx, |transcript, cx| transcript.go_to_end(cx));
        }
        let index = self.outbox.position(&about.name);
        let mut sending = Sending::new(about, outgoing.prompt);
        sending.order = order;
        match index {
            Some(index) => self.replace(index, sending, cx),
            None => self.outbox.prompts.push(sending),
        }
        // It's saved before it's sent. But if the disk is full, that's no reason to keep it here.
        self.save(cx);
        self.outbox_changed(cx);
        self.word_later(cx);
    }

    /// The user has changed a prompt that's still here. The new version takes its place, so the
    /// order stays as it was.
    fn replace(&mut self, index: usize, mut new: Sending, cx: &mut Context<Self>) {
        let old = self.withdraw(index, cx);
        new.may_be_there = old.may_be_there;
        if old.what == What::New && !old.may_be_there {
            // The host has never heard of it.
            if new.is_removal() {
                let id = new.id;
                self.editor.update(cx, |editor, cx| editor.arrived(id, cx));
                return;
            }
            new.about.what = What::New;
        }
        self.outbox.prompts.insert(index, new);
    }

    /// The draft forgets it, too.
    fn withdraw(&mut self, index: usize, cx: &mut Context<Self>) -> Sending {
        let old = self.outbox.withdraw(index);
        self.orders.retain(|order| *order != old.id);
        self.editor
            .update(cx, |editor, cx| editor.arrived(old.id, cx));
        old
    }

    /// The user doesn't want to send this any more.
    pub(super) fn take_back(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(index) = self.outbox.position(name) else {
            return;
        };
        let old = self.withdraw(index, cx);
        if old.what != What::New || old.may_be_there {
            // Only the host knows what has become of it.
            let waiting = self.find_waiting(name, cx);
            let when = waiting.map_or(old.when, |waiting| When::of(waiting.kind));
            let removal = OnItsWay {
                id: PromptId::new(),
                what: What::Remove,
                when,
                ..old.about
            };
            let removal = Sending::new(removal, Prompt::default());
            self.outbox.prompts.insert(index, removal);
        }
        self.save(cx);
        self.outbox_changed(cx);
    }

    /// Call this whenever something is different about the prompts in here.
    pub(super) fn outbox_changed(&mut self, cx: &mut Context<Self>) {
        self.deliver(cx);
        self.tell_waiting(cx);
        self.lock_start(cx);
        // The list shows a session with its first prompt, also if that was written very fast.
        cx.emit(Event::Changed);
        cx.notify();
    }

    /// Takes the first prompt to the host, unless there's one on its way already.
    fn deliver(&mut self, cx: &mut Context<Self>) {
        if self.outbox.delivery.is_some() {
            return;
        }
        let changing = self.editor.read(cx).changing().map(str::to_owned);
        let is_connected = self.host(cx).is_connected();
        let mut prompts = self.outbox.prompts.iter_mut();
        let Some(first) = prompts.find(|sending| !sending.is_stuck) else {
            return;
        };
        // The agent shouldn't get what the user is just changing. The others may build on it, so
        // they wait, too.
        if changing.as_ref() == Some(&first.name) && !first.is_removal() {
            return;
        }
        let is_order = first.order.is_some();
        first.may_be_there |= is_connected && !is_order;
        let (about, prompt) = (first.about.clone(), first.prompt.clone());
        let id = about.id;
        // The first prompt brings the session into being.
        let start = self.start.as_ref().filter(|_| about.what != What::Remove);
        let start = start.and_then(|start| {
            let start = start.read(cx);
            let folder = start.folder()?.clone();
            let uri = self.host(cx).paths.uri(&folder)?;
            Some((folder, uri, start.has_trusted()))
        });
        let host = self.host(cx);
        let (link, paths) = (host.link.clone(), host.paths.clone());
        let place = host.place().map(str::to_owned);
        let (session, chat) = (self.key.session.clone(), self.chat.clone());
        let written = cx.try_global::<Store>().map(Store::written);
        let patience = cx.background_executor().timer(LONGEST_SAVE);
        let mut trouble = self.listen_to_trouble(id, cx);
        let before = self.outbox.before.take();
        let (running, end) = oneshot::channel::<()>();
        let work = cx.background_spawn(async move {
            // It's gone with the last step, also if nobody wants the result any more.
            let _running = running;
            // The device may be away for hours, and the user is still here.
            if let Some(obstacle) = obstacle_in(&prompt) {
                return Err(NotSent::Refused(obstacle));
            }
            if let Some(before) = before {
                let _ = before.await;
            }
            if let Some(written) = written {
                select(written, patience).await;
            }
            if let Some((folder, uri, is_trusted)) = start {
                if is_trusted {
                    link.trust(&folder, true).await?;
                }
                link.create(&session, &uri).await?;
                link.subscribe(&session, None).await?;
                link.subscribe(&chat, Some(TURNS)).await?;
            }
            if is_order {
                // A prompt says itself which model it wants.
                if let Some(model) = about.model {
                    link.use_model(&chat, model).await?;
                }
                return Ok(());
            }
            let mut prompt = Arc::unwrap_or_clone(prompt);
            let tell = |file: &str| {
                let place = place.as_deref().unwrap_or("the host");
                trouble(format!("Copying {file} to {place}…"));
            };
            let brought = link.bring_files(&session, &mut prompt, &paths, tell).await;
            brought.map_err(NotSent::Refused)?;
            let (name, when) = (about.name, about.when);
            let prompt = message::message(&prompt, about.model, about.kept);
            let send = async || match about.what {
                What::New => link.prompt(&chat, &name, &prompt, when).await,
                What::Change => link.change_waiting(&chat, &name, &prompt, when).await,
                What::Remove => link.remove_waiting(&chat, &name, when).await,
            };
            Ok(link.with_tokio(insist(send, trouble)).await?)
        });
        let task = cx.spawn(async move |this, cx| {
            let done = work.await;
            let _ = this.update(cx, |this, cx| this.sent(id, done, cx));
        });
        self.outbox.delivery = Some(Delivery {
            id,
            end: end.shared(),
            _task: task,
        });
    }

    /// Shows why a prompt takes a while.
    fn listen_to_trouble(
        &self,
        id: PromptId,
        cx: &mut Context<Self>,
    ) -> impl FnMut(String) + Send + use<> {
        let (trouble, mut troubles) = unbounded_channel::<String>();
        cx.spawn(async move |this, cx| {
            while let Some(problem) = troubles.recv().await {
                let _ = this.update(cx, |this, cx| {
                    if let Some(sending) = this.outbox.get_mut(id) {
                        sending.problem = Some(problem.into());
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        move |problem| drop(trouble.send(problem))
    }

    fn sent(&mut self, id: PromptId, done: Result<(), NotSent>, cx: &mut Context<Self>) {
        self.outbox.delivery = None;
        let mut prompts = self.outbox.prompts.iter();
        let Some(index) = prompts.position(|sending| sending.id == id) else {
            return;
        };
        // It stays in the draft, and the app sends it again after a restart. The host counts it once.
        if let Err(NotSent::Unknown(problem)) = done {
            let text = format!("{problem} Kedge sends it again when it's started again.");
            let sending = &mut self.outbox.prompts[index];
            sending.problem = Some(text.into());
            sending.is_stuck = true;
            return self.outbox_changed(cx);
        }
        let mut sending = self.outbox.withdraw(index);
        if let (Some(order), Ok(())) = (sending.order.take(), &done) {
            // What the user has written stays in the draft until the command is over.
            cx.emit(Event::Run(order, Some(id)));
            return self.outbox_changed(cx);
        }
        self.orders.retain(|order| *order != id);
        self.editor.update(cx, |editor, cx| match &done {
            // Without the session, there's nothing to take back.
            Err(NotSent::NoSession(_)) if sending.is_removal() => editor.arrived(id, cx),
            Err(problem) => editor.failed(id, problem.text(), cx),
            Ok(()) => editor.arrived(id, cx),
        });
        if done.is_ok() && !sending.is_removal() {
            self.outbox.arrived.push(sending.name.clone());
        }
        self.save(cx);
        self.outbox_changed(cx);
    }

    /// If the user has forgotten the device, nothing goes there any more. Otherwise, prompts from long
    /// ago would go out if the two are paired again. They become a part of the draft.
    pub(super) fn look_for_the_end(&mut self, cx: &mut Context<Self>) {
        let device = self.host(cx).device.as_ref();
        if self.outbox.is_empty() || device.is_none_or(|device| device.is_paired) {
            return;
        }
        let reason = self.host(cx).only_watched().unwrap_or_default();
        self.bring_back(&reason, cx);
    }

    /// Prompts on their way to the host become a part of the draft again.
    pub(super) fn bring_back(&mut self, reason: &str, cx: &mut Context<Self>) {
        while !self.outbox.is_empty() {
            let last = self.outbox.prompts.len() - 1;
            let old = self.outbox.withdraw(last);
            self.orders.retain(|order| *order != old.id);
            self.editor.update(cx, |editor, cx| match old.is_removal() {
                true => editor.arrived(old.id, cx),
                false => editor.failed(old.id, reason, cx),
            });
        }
        self.save(cx);
        self.outbox_changed(cx);
    }

    /// Whether the session is coming into being right now, with the folder and the model that the
    /// user has chosen.
    pub(super) fn is_locked(&self) -> bool {
        self.start.is_some() && !self.outbox.is_empty()
    }

    fn lock_start(&self, cx: &mut Context<Self>) {
        let is_locked = self.is_locked();
        if let Some(start) = &self.start {
            start.update(cx, |start, cx| start.set_locked(is_locked, cx));
        }
    }

    /// The editor has to know which prompts can still be changed. The user may be changing one that
    /// the agent has just got.
    pub(super) fn tell_waiting(&mut self, cx: &mut Context<Self>) {
        let Some(chat) = self.state(cx) else { return };
        let mut arrived = std::mem::take(&mut self.outbox.arrived);
        arrived.retain(|name| !has(chat, name));
        let waiting = chat.queued_messages.iter().flatten();
        let waiting = waiting.map(|waiting| waiting.id.clone());
        let sending = self.outbox.iter().filter(|sending| !sending.is_removal());
        let sending = sending.map(|sending| sending.name.clone());
        let all = waiting.chain(sending).chain(arrived.iter().cloned());
        let all = all.collect();
        self.outbox.arrived = arrived;
        self.editor
            .update(cx, |editor, cx| editor.set_waiting(all, cx));
    }

    /// Whether the chat already shows a prompt with this name. The answer of the host may come
    /// later.
    pub(super) fn is_shown(&self, name: &str, cx: &App) -> bool {
        self.state(cx).is_some_and(|chat| has(chat, name))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn outgoing(replaces: Option<&str>, text: &str) -> Outgoing {
        Outgoing {
            id: PromptId::new(),
            replaces: replaces.map(str::to_owned),
            prompt: text.into(),
        }
    }

    /// As the editor has saved it.
    fn draft(sent: &[&Outgoing]) -> Draft {
        serde_json::from_value(json!({ "prompt": [], "sent": sent })).unwrap()
    }

    fn names(outbox: &Outbox) -> Vec<(&str, What, When)> {
        let prompts = outbox.iter();
        prompts.map(|it| (&*it.name, it.what, it.when)).collect()
    }

    #[test]
    fn the_queue_is_the_same_after_a_restart() {
        // The user has changed the first one on its way, and taken back another one.
        let (two, one) = (outgoing(None, "Two"), outgoing(Some("one"), "One?"));
        let saved = vec![
            OnItsWay {
                what: What::New,
                ..describe(&one, When::Later)
            },
            OnItsWay {
                id: PromptId::new(),
                name: "never".into(),
                what: What::Remove,
                ..describe(&two, When::Now)
            },
            describe(&two, When::Now),
            describe(&outgoing(None, "It has arrived"), When::Now),
        ];
        let mut outbox = Outbox::default();
        outbox.restore(&draft(&[&two, &one]), &[], saved.clone(), &[]);
        let two_name = two.id.to_string();
        assert_eq!(
            names(&outbox),
            [
                ("one", What::New, When::Later),
                ("never", What::Remove, When::Now),
                (&two_name, What::New, When::Now),
            ]
        );
        assert_eq!(outbox.saved(), saved[..3]);
        assert!(outbox.may_be_there(), "nobody knows how far they got");
    }

    #[test]
    fn an_older_version_only_knows_the_draft() {
        let (new, changed) = (outgoing(None, "New"), outgoing(Some("x"), "Changed"));
        let removed = outgoing(Some("y"), "");
        let mut outbox = Outbox::default();
        let draft = draft(&[&new, &changed, &removed]);
        outbox.restore(&draft, &[changed.id], Vec::new(), &[]);
        let new_name = new.id.to_string();
        assert_eq!(
            names(&outbox),
            [
                (&*new_name, What::New, When::Now),
                ("x", What::Change, When::Later),
                ("y", What::Remove, When::Now),
            ]
        );
        assert_eq!(outbox.later(), [changed.id]);
    }

    #[test]
    fn a_prompt_that_the_user_changes_comes_out_of_the_queue() {
        let mut outbox = Outbox::default();
        let one = outgoing(None, "One");
        let about = describe(&one, When::Now);
        let name = about.name.clone();
        outbox.prompts.push(Sending::new(about, one.prompt));
        assert!(!outbox.may_be_there());
        assert_eq!(outbox.hold(&name, false), Some("One".into()));
        assert_eq!(outbox.hold("another", false), None);
        let old = outbox.withdraw(0);
        assert_eq!((&*old.line, outbox.is_empty()), ("One", true));
    }
}
