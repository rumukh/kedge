//! A reply that's still being written.

use std::time::Duration;

use super::{
    output::Event,
    record::{Thinking, Thought},
    state::CUT_SHORT,
    turn::{Call, CallState, Item, PartId, Shown, reply_items, shown},
};
use crate::{
    id::{ExecutionId, PromptId, RequestId},
    message::{AssistantMessage, AssistantPart, StopReason},
    model::ReplyEvent,
    time::Timestamp,
};

/// What has arrived so far. Nothing of it is saved until the reply is complete.
#[derive(Clone, Debug)]
pub(super) struct Draft {
    pub request: RequestId,
    parts: Vec<Written>,
}

#[derive(Clone, Debug)]
enum Written {
    Text(String),
    Thinking {
        text: String,
        started: Timestamp,
        ended: Option<Timestamp>,
    },
    Call {
        id: ExecutionId,
        /// The server's ID, which may not be unique.
        server_id: String,
        tool: String,
        arguments: String,
    },
}

/// What a complete reply adds to the draft.
pub(super) struct Settled {
    pub calls: Vec<ExecutionId>,
    pub thinking: Thinking,
    pub events: Vec<Event>,
}

impl Draft {
    pub fn new(request: RequestId) -> Self {
        Self {
            request,
            parts: Vec::new(),
        }
    }

    /// Adds a piece. [`ReplyEvent::Finished`] isn't one.
    pub fn add(
        &mut self,
        turn: PromptId,
        now: Timestamp,
        piece: ReplyEvent,
        new_id: impl FnOnce() -> ExecutionId,
    ) -> Vec<Event> {
        match piece {
            ReplyEvent::Text(text) | ReplyEvent::Thinking(text) if text.is_empty() => Vec::new(),
            ReplyEvent::Text(text) => {
                if let Some(Written::Text(last)) = self.parts.last_mut() {
                    last.push_str(&text);
                    return vec![self.grew(turn, text)];
                }
                self.push(turn, now, Written::Text(text))
            }
            ReplyEvent::Thinking(text) => {
                if let Some(Written::Thinking { text: last, .. }) = self.parts.last_mut() {
                    last.push_str(&text);
                    return vec![self.grew(turn, text)];
                }
                let part = Written::Thinking {
                    text,
                    started: now,
                    ended: None,
                };
                self.push(turn, now, part)
            }
            ReplyEvent::ToolCallStarted { id, name } => {
                let part = Written::Call {
                    id: new_id(),
                    server_id: id,
                    tool: name,
                    arguments: String::new(),
                };
                self.push(turn, now, part)
            }
            ReplyEvent::ToolCallArguments { id, json } => {
                let call = self.parts.iter_mut().rev().find_map(|part| match part {
                    Written::Call {
                        id: call,
                        server_id,
                        arguments,
                        ..
                    } if *server_id == id => Some((*call, arguments)),
                    _ => None,
                });
                let Some((call, arguments)) = call else {
                    return Vec::new();
                };
                arguments.push_str(&json);
                vec![Event::ArgumentsAdded { turn, call, json }]
            }
            ReplyEvent::Finished(_) => Vec::new(),
        }
    }

    fn grew(&self, turn: PromptId, text: String) -> Event {
        Event::TextAdded {
            turn,
            part: self.part_id(self.parts.len() - 1),
            text,
        }
    }

    fn push(&mut self, turn: PromptId, now: Timestamp, part: Written) -> Vec<Event> {
        let mut events = Vec::from_iter(self.end_thinking(turn, now));
        self.parts.push(part);
        let item = self.item(self.parts.len() - 1);
        events.push(Event::ItemAdded { turn, item });
        events
    }

    /// The last part doesn't grow any more. Only for thinking does anyone want to know.
    fn end_thinking(&mut self, turn: PromptId, now: Timestamp) -> Option<Event> {
        let part = self.part_id(self.parts.len().checked_sub(1)?);
        match self.parts.last_mut() {
            Some(Written::Thinking { started, ended, .. }) if ended.is_none() => {
                *ended = Some(now);
                let took = now.since(*started);
                Some(Event::ThinkingEnded { turn, part, took })
            }
            _ => None,
        }
    }

    fn part_id(&self, index: usize) -> PartId {
        PartId {
            request: self.request,
            index: index as u32,
        }
    }

    fn item(&self, index: usize) -> Item {
        let id = self.part_id(index);
        match &self.parts[index] {
            Written::Text(text) => Item::Text {
                id,
                text: text.clone(),
            },
            Written::Thinking {
                text,
                started,
                ended,
            } => Item::Thinking {
                id,
                text: text.clone(),
                started: Some(*started),
                took: ended.map(|ended| ended.since(*started)),
            },
            Written::Call {
                id,
                tool,
                arguments,
                ..
            } => Item::Call(Call {
                id: *id,
                tool: tool.clone(),
                arguments: arguments.clone(),
                title: None,
                asked: None,
                state: CallState::Writing,
            }),
        }
    }

    pub fn items(&self) -> Vec<Item> {
        (0..self.parts.len())
            .map(|index| self.item(index))
            .collect()
    }

    /// The reply broke off, and nothing of it counts.
    pub fn drop_all(mut self, turn: PromptId) -> Option<Event> {
        self.drop_from(turn, 0)
    }

    /// Takes back everything from this part on.
    fn drop_from(&mut self, turn: PromptId, first: usize) -> Option<Event> {
        let (mut parts, mut calls) = (Vec::new(), Vec::new());
        for index in first..self.parts.len() {
            match &self.parts[index] {
                Written::Call { id, .. } => calls.push(*id),
                _ => parts.push(self.part_id(index)),
            }
        }
        self.parts.truncate(first);
        let nothing = parts.is_empty() && calls.is_empty();
        (!nothing).then_some(Event::ItemsDropped { turn, parts, calls })
    }

    fn thinking(&self) -> Thinking {
        let parts = self.parts.iter().zip(0..);
        parts
            .filter_map(|(part, index)| match part {
                Written::Thinking { started, ended, .. } => {
                    let took = ended.map_or(Duration::ZERO, |ended| ended.since(*started));
                    let thought = Thought {
                        started: *started,
                        millis: took.as_millis() as u64,
                    };
                    Some((index, thought))
                }
                _ => None,
            })
            .collect()
    }

    /// The reply is complete. Clients must end up with the same items as someone who reads it
    /// from the disk, whatever arrived before.
    pub fn settle(
        mut self,
        turn: PromptId,
        now: Timestamp,
        reply: &AssistantMessage,
        mut new_id: impl FnMut() -> ExecutionId,
    ) -> Settled {
        let mut events = Vec::from_iter(self.end_thinking(turn, now));
        let complete = shown(reply);
        let fits = self.parts.len() <= complete.len()
            && self
                .parts
                .iter()
                .zip(&complete)
                .all(|(part, complete)| part.is_start_of(complete));
        if !fits {
            events.extend(self.drop_from(turn, 0));
        }

        let calls: Vec<ExecutionId> = complete
            .iter()
            .enumerate()
            .filter(|(_, part)| matches!(part, Shown::Call(_)))
            .map(|(index, _)| match self.parts.get(index) {
                Some(Written::Call { id, .. }) => *id,
                _ => new_id(),
            })
            .collect();
        let thinking = self.thinking();

        let items = reply_items(self.request, reply, &calls, &thinking);
        for (index, item) in items.into_iter().enumerate() {
            let Some(written) = self.parts.get(index) else {
                events.push(Event::ItemAdded { turn, item });
                continue;
            };
            let (part, rest) = match (written, &item) {
                (Written::Text(start), Item::Text { id, text })
                | (Written::Thinking { text: start, .. }, Item::Thinking { id, text, .. }) => {
                    (*id, &text[start.len()..])
                }
                (_, Item::Call(call)) => {
                    let call = call.clone();
                    events.push(Event::CallChanged { turn, call });
                    continue;
                }
                _ => continue,
            };
            if !rest.is_empty() {
                let text = rest.to_owned();
                events.push(Event::TextAdded { turn, part, text });
            }
        }
        Settled {
            calls,
            thinking,
            events,
        }
    }

    /// The user stopped the model. What it had written stays, up to the first call. Calls of an
    /// incomplete reply never run.
    pub fn cut_short(
        mut self,
        turn: PromptId,
        now: Timestamp,
        model: String,
    ) -> (Option<(AssistantMessage, Thinking)>, Vec<Event>) {
        let mut events = Vec::from_iter(self.end_thinking(turn, now));
        let is_call = |part: &Written| matches!(part, Written::Call { .. });
        if let Some(first_call) = self.parts.iter().position(is_call) {
            events.extend(self.drop_from(turn, first_call));
        }

        let parts: Vec<AssistantPart> = self
            .parts
            .iter()
            .filter_map(|part| match part {
                Written::Text(text) => Some(AssistantPart::Text(text.clone())),
                Written::Thinking { text, .. } => Some(AssistantPart::Thinking(text.clone())),
                Written::Call { .. } => None,
            })
            .collect();
        if parts.is_empty() {
            return (None, events);
        }
        let reply = AssistantMessage {
            model,
            parts,
            native: None,
            stop: StopReason::Other(CUT_SHORT.into()),
            usage: None,
        };
        (Some((reply, self.thinking())), events)
    }
}

impl Written {
    fn is_start_of(&self, complete: &Shown<'_>) -> bool {
        match (self, complete) {
            (Self::Text(start), Shown::Text(text))
            | (Self::Thinking { text: start, .. }, Shown::Thinking(text)) => {
                text.starts_with(start.as_str())
            }
            (
                Self::Call {
                    server_id,
                    tool,
                    arguments,
                    ..
                },
                Shown::Call(call),
            ) => {
                call.id == *server_id
                    && call.name == *tool
                    && call.arguments.starts_with(arguments.as_str())
            }
            _ => false,
        }
    }
}
