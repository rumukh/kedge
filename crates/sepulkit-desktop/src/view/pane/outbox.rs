//! Prompts that the host doesn't have yet. What happens to them is decided in
//! [`outbox`](crate::outbox). This only brings it together with the editor and the rest of the pane.

use std::time::Duration;

use futures_util::future::select;
use gpui_kit::{AppContext as _, Context};
use sepulkit_editor::Outgoing;
use sepulkit_link::client::Failure;
use tokio::sync::mpsc::unbounded_channel;

use super::{Event, Pane, TURNS};
use crate::{
    note::Note,
    outbox::{Delay, Destination, Ended, NewSession, Outcome, Sending, Wish},
    store::Store,
};

/// A prompt goes out after this, even if it isn't on the disk yet.
const LONGEST_SAVE: Duration = Duration::from_secs(1);

impl Pane {
    pub(super) fn send(&mut self, outgoing: Outgoing, cx: &mut Context<Self>) {
        if self.outbox.has(outgoing.id) {
            // It's from before the app was closed, and it's on its way again.
            return;
        }
        let Ok(order) = self.find_order(&outgoing, cx) else {
            return;
        };
        self.problem = None;
        let is_command = order.is_some();
        match order {
            Some(order) => drop(self.early.insert(outgoing.id, order)),
            None => {
                let is_locked = self.extra(cx).locked;
                let asked = self.trust.take();
                let asked = asked.map(|folder| Note::Untrusted { folder, is_locked });
                self.hidden.extend(asked);
            }
        }
        if let Some(transcript) = &self.transcript
            && outgoing.replaces.is_none()
            && !is_command
        {
            transcript.update(cx, |transcript, cx| transcript.go_to_end(cx));
        }
        self.end_automation(cx);
        let wish = Wish {
            when: self.when.take(),
            usual: self.when_of_enter(cx),
            model: self.model.clone().filter(|_| self.start.is_some()),
            is_command,
        };
        let chat = self.state(cx);
        for id in self.outbox.add(outgoing, wish, chat) {
            self.editor.update(cx, |editor, cx| editor.arrived(id, cx));
        }
        // It's saved before it's sent. But if the disk is full, that's no reason to keep it here.
        self.save(cx);
        self.outbox_changed(cx);
        self.word_later(cx);
    }

    /// The user doesn't want to send this any more.
    pub(super) fn take_back(&mut self, name: &str, cx: &mut Context<Self>) {
        let chat = self.state(cx);
        let Some(id) = self.outbox.take_back(name, chat) else {
            return;
        };
        self.editor.update(cx, |editor, cx| editor.arrived(id, cx));
        self.save(cx);
        self.outbox_changed(cx);
    }

    /// Call this whenever something is different about the prompts in here.
    pub(super) fn outbox_changed(&mut self, cx: &mut Context<Self>) {
        self.early.retain(|id, _| self.outbox.has(*id));
        self.deliver(cx);
        self.tell_waiting(cx);
        self.lock_start(cx);
        // The list shows a session with its first prompt, also if that was written very fast.
        cx.emit(Event::Changed);
        cx.notify();
    }

    /// Takes the next prompt to the host, unless there's one on its way already.
    pub(super) fn deliver(&mut self, cx: &mut Context<Self>) {
        if self.is_leaving {
            return;
        }
        let is_connected = self.host(cx).is_connected();
        let changing = self.editor.read(cx).changing();
        let Some(delivery) = self.outbox.deliver(changing, is_connected) else {
            return;
        };
        let start = self.start.as_ref().and_then(|start| {
            let start = start.read(cx);
            Some(NewSession {
                place: start.place()?.clone(),
                is_trusted: start.has_trusted(),
            })
        });
        let host = self.host(cx);
        let to = Destination {
            link: host.link.clone(),
            place: host.place().map(str::to_owned),
            session: self.key.session.clone(),
            chat: self.chat.clone(),
            start,
            turns: TURNS,
        };
        let written = cx.try_global::<Store>().map(Store::written);
        let patience = cx.background_executor().timer(LONGEST_SAVE);
        let saved = async move {
            if let Some(written) = written {
                select(written, patience).await;
            }
        };
        let tell = self.listen(cx);
        let work = cx.background_spawn(delivery.run(to, saved, tell));
        cx.spawn(async move |this, cx| {
            if let Some(outcome) = work.await {
                let _ = this.update(cx, |this, cx| this.sent(outcome, cx));
            }
        })
        .detach();
    }

    /// Shows why a prompt takes a while.
    fn listen(&self, cx: &mut Context<Self>) -> impl FnMut(Delay) + Send + use<> {
        let (sender, mut delays) = unbounded_channel();
        cx.spawn(async move |this, cx| {
            while let Some(delay) = delays.recv().await {
                let _ = this.update(cx, |this, cx| {
                    this.outbox.delayed(delay);
                    cx.notify();
                });
            }
        })
        .detach();
        move |delay| drop(sender.send(delay))
    }

    fn sent(&mut self, outcome: Outcome, cx: &mut Context<Self>) {
        let Some(ended) = self.outbox.ended(outcome) else {
            return;
        };
        match ended {
            Ended::Stuck => return self.outbox_changed(cx),
            Ended::Ready(sending) => {
                // What the user has written stays in the draft until the command is over.
                if let Some(order) = self.early.remove(&sending.id) {
                    cx.emit(Event::Run(order, Some(sending.id)));
                }
                return self.outbox_changed(cx);
            }
            Ended::Arrived(sending) => {
                self.editor
                    .update(cx, |editor, cx| editor.arrived(sending.id, cx));
            }
            Ended::Refused(sending, why) => {
                self.editor
                    .update(cx, |editor, cx| editor.failed(sending.id, why, cx));
            }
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
        let all = self.outbox.give_back();
        self.put_back(all, reason, cx);
    }

    /// The connection is lost, so the same happens to what's for extensions, see
    /// [`give_back_commands`](crate::outbox::Outbox::give_back_commands).
    pub(super) fn bring_commands_back(&mut self, cx: &mut Context<Self>) {
        let commands = self.outbox.give_back_commands();
        if !commands.is_empty() {
            self.put_back(commands, &Failure::Away.to_string(), cx);
        }
    }

    fn put_back(&mut self, all: Vec<Sending>, reason: &str, cx: &mut Context<Self>) {
        // Each one comes above the others.
        for old in all.into_iter().rev() {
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
        let all = self.outbox.waiting(chat);
        self.editor
            .update(cx, |editor, cx| editor.set_waiting(all, cx));
    }
}
