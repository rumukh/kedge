//! What clients do to a session.

use ahp_types::{
    actions::{
        ActionOrigin, ChatPendingMessageRemovedAction, ChatPendingMessageSetAction,
        ChatToolCallConfirmedAction, SessionActiveClientRemovedAction,
        SessionActiveClientSetAction, StateAction,
    },
    state::{Message, ModelSelection, PendingMessageKind, SessionActiveClient},
};
use kedge_core::{
    agent::{Decision, Delivery, Event, Input, ModelChoice, Prompt, Taken},
    id::ExecutionId,
};
use uuid::Uuid;

use super::open::Open;
use crate::{hub::ConnectionId, models, names, prompts, rpc::Fault};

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

impl Open {
    /// Carries out what a client wants. Whatever follows from it was told to everyone when this
    /// returns. After an error, nothing has changed.
    pub fn carry_out(
        &mut self,
        part: Part,
        action: &StateAction,
        origin: &ActionOrigin,
        connection: ConnectionId,
    ) -> Result<Accepted, Fault> {
        self.echo = Some((action.clone(), origin.clone()));
        let result = match part {
            Part::Session => self.change_session(action, &origin.client_id, connection),
            Part::Chat => self.change_chat(action),
        };
        self.echo = None;
        result
    }

    fn change_session(
        &mut self,
        action: &StateAction,
        client: &str,
        connection: ConnectionId,
    ) -> Result<Accepted, Fault> {
        match action {
            StateAction::SessionTitleChanged(change) => {
                let title: String = change.title.trim().chars().take(LONGEST_TITLE).collect();
                self.agent.set_title(title)?;
                self.tell_session(action.clone());
            }
            StateAction::SessionIsReadChanged(change) => self.set_read(change.is_read),
            StateAction::SessionIsArchivedChanged(change) => self.set_archived(change.is_archived),
            StateAction::SessionActiveClientSet(change) => {
                let new = &change.active_client;
                if new.client_id != client {
                    let message = "A client can only speak for itself.";
                    return Err(Fault::invalid(message));
                }
                self.client_joined(new, connection);
            }
            StateAction::SessionActiveClientRemoved(change) => {
                if change.client_id != client {
                    let message = "A client can only speak for itself.";
                    return Err(Fault::invalid(message));
                }
                if self.clients.remove(client).is_none() {
                    return Ok(Accepted::Already);
                }
                self.tell_session(action.clone());
            }
            StateAction::SessionDefaultChatChanged(change) => {
                if change.default_chat.as_ref() != Some(&self.chat_uri) {
                    let message = "A session has only one chat in Kedge.";
                    return Err(Fault::invalid(message));
                }
                self.tell_session(action.clone());
            }
            _ => return Err(unsupported()),
        }
        Ok(Accepted::Done)
    }

    fn change_chat(&mut self, action: &StateAction) -> Result<Accepted, Fault> {
        match action {
            StateAction::ChatTurnStarted(new) if new.queued_message_id.is_some() => {
                if new.queued_message_id.as_ref() != Some(&new.turn_id) {
                    let message = "In Kedge, a turn has the same ID as its prompt.";
                    return Err(Fault::invalid(message));
                }
                let prompt = names::prompt_id(&new.turn_id);
                return self.pass_on(Input::StartPrompt(prompt));
            }
            StateAction::ChatTurnStarted(new) => {
                let prompt = self.read_prompt(&new.turn_id, &new.message, Delivery::Queue)?;
                let (accepted, events) = self.send(prompt)?;
                self.show(events);
                return Ok(accepted);
            }
            StateAction::ChatPendingMessageSet(new) => return self.queue(new),
            StateAction::ChatPendingMessageRemoved(old) => return self.unqueue(old),
            StateAction::ChatQueuedMessagesReordered(new) => {
                let order = new.order.iter().map(|name| names::prompt_id(name));
                let taken = self.pass_on(Input::OrderPrompts(order.collect()))?;
                if taken == Accepted::Already {
                    // It's already in this order, or nothing is waiting.
                    let has_list = self.chat.queued_messages.is_some();
                    let origin = self.echo.take().filter(|_| has_list);
                    if let Some(echo) = origin {
                        self.echo = Some(echo);
                        self.tell_chat(action.clone());
                    }
                }
                return Ok(taken);
            }
            StateAction::ChatToolCallConfirmed(answer) => return self.answer(answer),
            StateAction::ChatTurnCancelled(stop) => {
                let turn = names::prompt_id(&stop.turn_id);
                // The turn ends when everything that runs has stopped, and not before.
                self.stopping = self.echo.take();
                let taken = self.pass_on(Input::Stop { turn });
                if !matches!(taken, Ok(Accepted::Done)) {
                    self.stopping = None;
                }
                return taken;
            }
            StateAction::ChatTurnResume(resume) => {
                let turn = names::prompt_id(&resume.turn_id);
                return self.pass_on(Input::Resume { turn });
            }
            StateAction::ChatDraftChanged(change) => {
                self.marks.draft.clone_from(&change.draft);
                self.marks_are_saved = false;
            }
            StateAction::ChatIsReadChanged(change) => {
                self.marks.chat_read = change.is_read;
                self.marks_are_saved = false;
            }
            StateAction::ChatIsArchivedChanged(change) => {
                self.marks.chat_archived = change.is_archived;
                self.marks_are_saved = false;
            }
            _ => return Err(unsupported()),
        }
        self.tell_chat(action.clone());
        Ok(Accepted::Done)
    }

    fn pass_on(&mut self, input: Input) -> Result<Accepted, Fault> {
        let (answer, events) = self.give(input)?;
        self.show(events);
        Ok(answer?.into())
    }

    // Prompts.

    fn read_prompt(
        &self,
        name: &str,
        message: &Message,
        delivery: Delivery,
    ) -> Result<Prompt, Fault> {
        let known = self.host.remembered.get().models;
        let blobs = self.host.store.blobs();
        prompts::read(name, message, delivery, &known, &*blobs)
    }

    fn send(&mut self, prompt: Prompt) -> Result<(Accepted, Vec<Event>), Fault> {
        let model = prompt.model.clone();
        let (answer, events) = self.give(Input::Prompt(prompt))?;
        let accepted = match answer {
            Ok(taken) => taken.into(),
            Err(refusal) => {
                self.show(events);
                return Err(refusal.into());
            }
        };
        if let (Some(model), Accepted::Done) = (model, accepted) {
            self.host.prefer(model);
        }
        Ok((accepted, events))
    }

    /// If nothing is running, the prompt starts at once. But whoever has sent it is waiting for
    /// an echo, and AHP wants every prompt to go through the queue.
    fn queue(&mut self, new: &ChatPendingMessageSetAction) -> Result<Accepted, Fault> {
        let delivery = prompts::delivery(new.kind);
        let prompt = self.read_prompt(&new.id, &new.message, delivery)?;
        let id = prompt.id;
        let waiting = prompts::show_waiting(&prompt);
        let (accepted, mut events) = self.send(prompt)?;
        if accepted == Accepted::Already {
            self.show(events);
            return Ok(accepted);
        }
        let is_shown = events
            .iter()
            .any(|event| matches!(event, Event::PromptWaiting(prompt) if prompt.id == id));
        if let Some(waiting) = waiting.filter(|_| !is_shown) {
            self.tell_chat(StateAction::ChatPendingMessageSet(
                ChatPendingMessageSetAction {
                    kind: new.kind,
                    id: waiting.id,
                    message: waiting.message,
                },
            ));
        }
        for event in &mut events {
            if let Event::TurnStarted { turn, waited, .. } = event
                && *turn == id
            {
                *waited = true;
            }
        }
        self.show(events);
        Ok(accepted)
    }

    fn unqueue(&mut self, old: &ChatPendingMessageRemovedAction) -> Result<Accepted, Fault> {
        let mut waiting = self.chat.queued_messages.iter().flatten();
        if let Some(waiting) = waiting.find(|waiting| waiting.id == old.id)
            && waiting.kind.unwrap_or(PendingMessageKind::Queued) != old.kind
        {
            let message = "This prompt is waiting, but in another way.";
            return Err(Fault::invalid(message));
        }
        self.pass_on(Input::RemovePrompt(names::prompt_id(&old.id)))
    }

    pub fn use_model(&mut self, model: &ModelSelection) -> Result<Accepted, Fault> {
        let choice: ModelChoice = models::choose(model, &self.host.remembered.get().models)?;
        let accepted = self.pass_on(Input::UseModel(choice.clone()))?;
        self.host.prefer(choice);
        Ok(accepted)
    }

    // Questions.

    fn answer(&mut self, answer: &ChatToolCallConfirmedAction) -> Result<Accepted, Fault> {
        let is_running = |turn: &ahp_types::state::ActiveTurn| turn.id == answer.turn_id;
        let call = Uuid::try_parse(&answer.tool_call_id).map(ExecutionId);
        let call = call
            .ok()
            .filter(|_| self.chat.active_turn.as_ref().is_some_and(is_running));
        let call = call.ok_or(kedge_core::agent::Refusal::NotOpen)?;
        if answer.edited_tool_input.is_some() {
            let message = "Kedge can't change a call. Refuse it and say what you want instead.";
            return Err(Fault::invalid(message));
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

    // Clients that take part in the session.

    pub fn client_joined(&mut self, client: &SessionActiveClient, connection: ConnectionId) {
        self.clients.insert(client.client_id.clone(), connection);
        // Kedge only uses its own tools, so it doesn't pretend to have others.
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
    Fault::invalid("Kedge doesn't support this.")
}
