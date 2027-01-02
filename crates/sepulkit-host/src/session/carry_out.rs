//! What clients do to a session.

use std::path::Path;

use ahp_types::{
    actions::{
        ActionOrigin, ChatPendingMessageRemovedAction, ChatPendingMessageSetAction,
        ChatToolCallConfirmedAction, SessionActiveClientRemovedAction,
        SessionActiveClientSetAction, StateAction,
    },
    state::{
        Message, ModelSelection, PendingMessageKind, ResponsePart, SessionActiveClient,
        ToolCallCancellationReason, ToolCallConfirmationReason, ToolCallState, Turn, TurnState,
    },
};
use sepulkit_core::{
    agent::{Call, Decision, Delivery, Input, ModelChoice, Prompt, Refusal, Taken},
    id::{ExecutionId, GrantId, PromptId},
};
use sepulkit_link::{
    extension::{self, Timing},
    files,
};
use sepulkit_store::{Care, StoreError};
use uuid::Uuid;

use super::open::Open;
use crate::{hub::ConnectionId, names, prompts, rpc::Fault, show};

/// In characters.
const LONGEST_TITLE: usize = 500;

/// Whether an action changes something about the whole session or about its chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Session,
    Chat,
}

/// What came of an action that was accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accepted {
    Done,
    /// The same had been done before.
    Already,
}

impl From<Taken> for Accepted {
    fn from(taken: Taken) -> Self {
        match taken {
            Taken::Done => Self::Done,
            Taken::Already | Taken::TooLate => Self::Already,
        }
    }
}

/// Why something that a client wants isn't done.
#[derive(Debug)]
pub enum Trouble {
    /// Nothing has changed.
    Refused(Fault),
    /// The agent has taken it, but nothing happens before it's saved.
    NotSaved,
}

impl From<Fault> for Trouble {
    fn from(fault: Fault) -> Self {
        Self::Refused(fault)
    }
}

impl From<Refusal> for Trouble {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal.into())
    }
}

impl From<StoreError> for Trouble {
    fn from(error: StoreError) -> Self {
        Self::Refused(error.into())
    }
}

impl Open {
    /// Carries out what a client wants, and tells everyone what follows from it. If it isn't
    /// saved, give the [answer](Open::answer_later) for the client to this session. `by` is the
    /// right with which it does this, if it's on another device.
    pub fn carry_out(
        &mut self,
        part: Part,
        action: StateAction,
        origin: ActionOrigin,
        connection: ConnectionId,
        by: Option<GrantId>,
    ) -> Result<Accepted, Trouble> {
        if self.is_late(&action) {
            return Err(Trouble::NotSaved);
        }
        let client = origin.client_id.clone();
        self.echo = Some((action.clone(), origin));
        self.by = by;
        let result = match part {
            Part::Session => self.change_session(&action, &client, connection),
            Part::Chat => self.change_chat(&action),
        };
        self.by = None;
        if !matches!(result, Err(Trouble::NotSaved)) {
            self.echo = None;
        }
        result
    }

    fn change_session(
        &mut self,
        action: &StateAction,
        client: &str,
        connection: ConnectionId,
    ) -> Result<Accepted, Trouble> {
        match action {
            StateAction::SessionTitleChanged(change) => {
                let title: String = change.title.trim().chars().take(LONGEST_TITLE).collect();
                self.agent.set_title(title, Care::Sync)?;
                self.tell_session(action.clone());
            }
            StateAction::SessionIsReadChanged(change) => {
                if !change.is_read {
                    // Whoever wants to see it again doesn't want it to go away, and counts on finding it.
                    self.stay_in_list();
                    self.save_decision(|marks| marks.read = false)?;
                }
                self.set_read(change.is_read);
            }
            StateAction::SessionIsArchivedChanged(change) => {
                self.user_has_moved_it(change.is_archived)?;
            }
            StateAction::SessionActiveClientSet(change) => {
                let new = &change.active_client;
                if new.client_id != client {
                    let message = "A client can only speak for itself.";
                    return Err(Fault::invalid(message).into());
                }
                self.client_joined(new, connection);
            }
            StateAction::SessionActiveClientRemoved(change) => {
                if change.client_id != client {
                    let message = "A client can only speak for itself.";
                    return Err(Fault::invalid(message).into());
                }
                if self.clients.remove(client).is_none() {
                    return Ok(Accepted::Already);
                }
                self.tell_session(action.clone());
            }
            StateAction::SessionDefaultChatChanged(change) => {
                if change.default_chat.as_ref() != Some(&self.chat_uri) {
                    let message = "A session has only one chat that takes prompts.";
                    return Err(Fault::invalid(message).into());
                }
                self.tell_session(action.clone());
            }
            _ => return Err(unsupported().into()),
        }
        Ok(Accepted::Done)
    }

    fn change_chat(&mut self, action: &StateAction) -> Result<Accepted, Trouble> {
        match action {
            StateAction::ChatTurnStarted(new) if new.queued_message_id.is_some() => {
                if new.queued_message_id.as_ref() != Some(&new.turn_id) {
                    let message = "In Sepulkit, a turn has the same ID as its prompt.";
                    return Err(Fault::invalid(message).into());
                }
                let prompt = names::prompt_id(&new.turn_id);
                let mut waiting = self.agent.agent().waiting().iter();
                let waiting = waiting.find(|waiting| waiting.id == prompt);
                if waiting.is_some_and(|waiting| waiting.model.is_none()) {
                    self.need_model()?;
                }
                return self.pass_on(Input::StartPrompt(prompt));
            }
            StateAction::ChatTurnStarted(new) => {
                let prompt = self.read_prompt(&new.turn_id, &new.message, Delivery::Queue)?;
                // Only `chat/pendingMessageSet` changes a waiting prompt. Somebody else may have
                // done that, and then this one comes again because its first answer got lost.
                let mut waiting = self.agent.agent().waiting().iter();
                let waiting = waiting.find(|waiting| waiting.id == prompt.id);
                if waiting.is_some_and(|waiting| waiting.message != prompt.message) {
                    let message = "A prompt with this ID is already waiting, with another text.";
                    return Err(Fault::invalid(message).into());
                }
                self.has_heard_from(&new.message.origin.kind);
                return self.pass_on(Input::Prompt(prompt));
            }
            StateAction::ChatPendingMessageSet(new) => {
                let delivery = self.delivery(new);
                let prompt = self.read_prompt(&new.id, &new.message, delivery)?;
                self.has_heard_from(&new.message.origin.kind);
                return self.pass_on(Input::Prompt(prompt));
            }
            StateAction::ChatPendingMessageRemoved(old) => return self.unqueue(old),
            StateAction::ChatQueuedMessagesReordered(new) => {
                let order = new.order.iter().map(|name| names::prompt_id(name));
                let taken = self.pass_on(Input::OrderPrompts(order.collect()))?;
                if taken == Accepted::Done || self.chat.queued_messages.is_none() {
                    return Ok(taken);
                }
                // It's already in this order, but whoever has sent this waits for an echo.
            }
            StateAction::ChatToolCallConfirmed(answer) => return self.decide(answer),
            StateAction::ChatTurnCancelled(stop) => return self.stop(&stop.turn_id),
            StateAction::ChatTurnResume(resume) => {
                if self.was_resumed(&resume.turn_id) {
                    return Ok(Accepted::Already);
                }
                self.need_model()?;
                let turn = names::prompt_id(&resume.turn_id);
                self.may_resume(turn)?;
                return self.pass_on(Input::Resume { turn });
            }
            StateAction::ChatDraftChanged(change) => {
                self.marks.draft.clone_from(&change.draft);
                self.marks_have_changed();
            }
            StateAction::ChatIsReadChanged(change) => {
                self.marks.chat_read = change.is_read;
                self.marks_have_changed();
            }
            StateAction::ChatIsArchivedChanged(change) => {
                self.marks.chat_archived = change.is_archived;
                self.marks_have_changed();
                self.look_at_keeping();
            }
            _ => return Err(unsupported().into()),
        }
        self.tell_chat(action.clone());
        Ok(Accepted::Done)
    }

    /// The turn ends when everything that runs has stopped, and not before.
    fn stop(&mut self, turn_id: &str) -> Result<Accepted, Trouble> {
        let last = self.chat.turns.last();
        if last.is_some_and(|turn| turn.id == turn_id && turn.state == TurnState::Cancelled) {
            return Ok(Accepted::Already);
        }
        let is_first = self.stopping.is_none();
        if is_first {
            self.stopping = self.echo.take();
        }
        let turn = names::prompt_id(turn_id);
        let taken = self.pass_on(Input::Stop { turn });
        if is_first && !matches!(taken, Ok(Accepted::Done) | Err(Trouble::NotSaved)) {
            self.stopping = None;
        }
        taken
    }

    /// Whether a failed turn goes on, or has come to a better end by now. A client that has lost
    /// its connection asks again.
    fn was_resumed(&self, turn_id: &str) -> bool {
        let running = self.chat.active_turn.as_ref();
        let last = self.chat.turns.last().filter(|turn| turn.id == turn_id);
        let had_failed = |turn: &Turn| {
            let mut parts = turn.response_parts.iter();
            turn.state != TurnState::Error && parts.any(|it| matches!(it, ResponsePart::Error(_)))
        };
        running.is_some_and(|turn| turn.id == turn_id) || last.is_some_and(had_failed)
    }

    // Prompts.

    /// From an extension. `by` is the right of whoever has done something in it.
    pub fn take_prompt(
        &mut self,
        prompt: Prompt,
        by: Option<GrantId>,
    ) -> Result<Accepted, Trouble> {
        // Then it isn't for the model.
        if prompt.missing.is_none() {
            self.need_model()?;
        }
        self.by = by;
        let taken = self.pass_on(Input::Prompt(prompt));
        self.by = None;
        taken
    }

    /// When the agent gets this. If the user hasn't said that, it's decided here, because nothing can happen
    /// any more between this and the prompt.
    fn delivery(&self, new: &ChatPendingMessageSetAction) -> Delivery {
        let timing: Option<Timing> = extension::from_meta(new.message.meta.as_ref());
        let Some(timing) = timing.filter(|timing| timing.undecided) else {
            return prompts::delivery(new.kind);
        };
        let agent = self.agent.agent();
        let is_for_run = agent.work_of_turn().flatten().is_some();
        let is_answered = |call: &Call| timing.asked == Some(call.id.to_string());
        match is_for_run && !agent.questions().iter().any(is_answered) {
            true => Delivery::Queue,
            false => Delivery::Steer,
        }
    }

    fn read_prompt(
        &mut self,
        name: &str,
        message: &Message,
        delivery: Delivery,
    ) -> Result<Prompt, Fault> {
        let model = message.model.as_ref();
        let model = model.map(|model| self.choose(model)).transpose();
        let is_known = |open: &Self| open.has_prompt(names::prompt_id(name));
        let model = match model {
            // It came before, when there still was this model. So that's no reason to refuse it.
            Err(_) if is_known(self) => None,
            model => model?,
        };
        if model.is_none() && !(self.is_model_missing() && is_known(self)) {
            self.need_model()?;
        }
        let blobs = self.host.store.blobs();
        let message = prompts::without_keys(message, &self.host.hidden);
        let mut prompt = prompts::read(name, &message, delivery, model, &*blobs)?;
        // Earlier versions haven't told the model. If one of them has accepted this, it's still the same prompt.
        if prompt.from_agent && !self.agent.agent().knows(prompt.id, &prompt.message) {
            prompts::say_who(&mut prompt, self.marks.started_by.is_some());
        }
        let mut waiting = self.agent.agent().waiting().iter();
        if let Some(waiting) = waiting.find(|waiting| waiting.id == prompt.id) {
            prompts::keep_sender(&mut prompt, waiting);
        }
        // Whoever has set up an automation also answers for what other agents do for it.
        if let Some(work) = prompt
            .work
            .filter(|_| prompt.from_agent && self.by.is_none())
        {
            self.host.automations.shown.wait();
            self.by = self.host.automations.right_of(work);
            self.host.devices.check(self.by)?;
        }
        Ok(prompt)
    }

    /// Whatever comes next is for the model of this session. That one may not exist any more, or
    /// the agent may not know what it can do.
    fn need_model(&mut self) -> Result<(), Fault> {
        if self.is_model_missing() {
            let model = &self.agent.agent().model().model;
            return Err(Fault::invalid(match model.as_str() {
                "" => "This session has no model yet. Choose one first.".into(),
                model => format!(
                    "The model of this session, \"{model}\", doesn't exist any more. Choose \
                     another one first."
                ),
            }));
        }
        self.refresh_model();
        Ok(())
    }

    pub fn has_prompt(&self, id: PromptId) -> bool {
        let agent = self.agent.agent();
        let reader = || self.host.store.read(self.id).ok();
        agent.turn() == Some(id)
            || agent.waiting().iter().any(|waiting| waiting.id == id)
            || reader().is_some_and(|reader| matches!(reader.turn(id), Ok(Some(_))))
    }

    fn unqueue(&mut self, old: &ChatPendingMessageRemovedAction) -> Result<Accepted, Trouble> {
        let mut waiting = self.chat.queued_messages.iter().flatten();
        if let Some(waiting) = waiting.find(|waiting| waiting.id == old.id)
            && waiting.kind.unwrap_or(PendingMessageKind::Queued) != old.kind
        {
            let message = "This prompt is waiting, but in another way.";
            return Err(Fault::invalid(message).into());
        }
        self.pass_on(Input::RemovePrompt(names::prompt_id(&old.id)))
    }

    /// If it says nothing about how long the conversation may get, this doesn't change.
    fn choose(&self, model: &ModelSelection) -> Result<ModelChoice, Fault> {
        let long_context = self.agent.agent().model().long_context;
        self.host.choose_model(model, long_context)
    }

    pub fn use_model(
        &mut self,
        model: &ModelSelection,
        by_agent: bool,
    ) -> Result<Accepted, Trouble> {
        let choice = self.choose(model)?;
        let accepted = self.pass_on(Input::UseModel(choice.clone()));
        // If it isn't saved yet, the agent has it all the same, and nobody comes here again.
        if !by_agent && !matches!(accepted, Err(Trouble::Refused(_))) {
            self.prefer(choice);
        }
        accepted
    }

    // The folder.

    /// Without a folder, it's a chat from then on.
    pub fn move_to(&mut self, folder: Option<&Path>) -> Result<Accepted, Trouble> {
        let Some(folder) = folder else {
            return self.become_chat();
        };
        let folder = files::real_path(folder)
            .ok()
            .filter(|folder| folder.is_dir())
            .ok_or_else(|| Fault::invalid(format!("There's no folder {}.", folder.display())))?;
        self.enter(folder)
    }

    fn become_chat(&mut self) -> Result<Accepted, Trouble> {
        if self.is_chat() {
            self.update_instructions();
            if !self.is_folder_missing {
                return Ok(Accepted::Already);
            }
        }
        // It may have been one before.
        let mut before = self.host.chats.of(self.agent.info()).into_iter();
        if let Some(folder) = before.find(|folder| folder.is_dir()) {
            return self.enter(folder);
        }
        let new = self.host.new_chat_folder()?;
        let entered = self.enter(new.path().to_owned());
        // If it can't be saved now, that comes later.
        if !matches!(entered, Err(Trouble::Refused(_))) {
            new.keep();
        }
        entered
    }

    // Questions.

    fn decide(&mut self, answer: &ChatToolCallConfirmedAction) -> Result<Accepted, Trouble> {
        if self.was_decided(answer) == Some(answer.approved) {
            return Ok(Accepted::Already);
        }
        let is_running = |turn: &ahp_types::state::ActiveTurn| turn.id == answer.turn_id;
        let call = Uuid::try_parse(&answer.tool_call_id).map(ExecutionId);
        let call = call
            .ok()
            .filter(|_| self.chat.active_turn.as_ref().is_some_and(is_running));
        let call = call.ok_or(Refusal::NotOpen)?;
        if answer.edited_tool_input.is_some() {
            let message = "Sepulkit can't change a call. Refuse it and say what you want instead.";
            return Err(Fault::invalid(message).into());
        }
        let decision = if answer.approved {
            Decision::Approve
        } else {
            let suggestion = answer.user_suggestion.as_ref();
            let reason = answer
                .reason_message
                .as_ref()
                .map(|reason| reason.as_text());
            let message = suggestion.map(|it| it.text.as_str()).or(reason);
            let message = message.map(str::trim).filter(|message| !message.is_empty());
            Decision::Deny {
                message: message.map(str::to_owned),
            }
        };
        self.pass_on(Input::Decide { call, decision })
    }

    /// Whether the user has already approved this call. A client that has lost its connection asks
    /// again.
    fn was_decided(&self, answer: &ChatToolCallConfirmedAction) -> Option<bool> {
        let running = self.chat.active_turn.iter();
        let running = running.map(|turn| (&turn.id, &turn.response_parts));
        let ended = self.chat.turns.iter();
        let ended = ended.map(|turn| (&turn.id, &turn.response_parts));
        let mut turns = running.chain(ended);
        let (_, parts) = turns.find(|(id, _)| **id == answer.turn_id)?;
        let mut calls = parts.iter().filter_map(|part| match part {
            ResponsePart::ToolCall(call) => Some(&call.tool_call),
            _ => None,
        });
        let approved = |confirmed: &ToolCallConfirmationReason| {
            (*confirmed == ToolCallConfirmationReason::UserAction).then_some(true)
        };
        match calls.find(|call| show::tool_call_id(call) == Some(&answer.tool_call_id))? {
            ToolCallState::Running(call) => approved(&call.confirmed),
            ToolCallState::Completed(call) => approved(&call.confirmed),
            ToolCallState::Cancelled(call) => {
                (call.reason == ToolCallCancellationReason::Denied).then_some(false)
            }
            _ => None,
        }
    }

    // Clients that take part in the session.

    pub fn client_joined(&mut self, client: &SessionActiveClient, connection: ConnectionId) {
        self.clients.insert(client.client_id.clone(), connection);
        // Sepulkit only uses its own tools, so it doesn't pretend to have others.
        let active_client = SessionActiveClient {
            client_id: client.client_id.clone(),
            display_name: client.display_name.clone(),
            tools: Vec::new(),
            customizations: None,
        };
        self.tell_session(StateAction::SessionActiveClientSet(
            SessionActiveClientSetAction { active_client },
        ));
    }

    /// The client has gone, unless it has come back through another connection.
    pub fn client_left(&mut self, client: &str, connection: ConnectionId) {
        if self.clients.get(client) == Some(&connection) {
            self.clients.remove(client);
            let client_id = client.to_owned();
            self.tell_session(StateAction::SessionActiveClientRemoved(
                SessionActiveClientRemovedAction { client_id },
            ));
        }
    }
}

fn unsupported() -> Fault {
    Fault::invalid("Sepulkit doesn't support this.")
}
