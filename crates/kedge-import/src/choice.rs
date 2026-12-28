//! Which model a session goes on with, and what the user has chosen for it.

use std::time::{Duration, Instant};

use crate::{
    event::{self, Event},
    journal::{Journal, JournalError, Tail},
};

/// What the lines start with that can say so.
pub(crate) const STARTS: [&str; 3] = [
    "{\"type\":\"session.model_change\"",
    "{\"type\":\"session.resume\"",
    "{\"type\":\"session.start\"",
];

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Choice {
    pub model: String,
    pub effort: Option<String>,
    /// Whether the conversation may get so long that it costs more. `None` if nobody has chosen.
    pub long_context: Option<bool>,
}

impl Choice {
    /// `None` if this event says nothing about it.
    pub fn of(event: &Event<'_>) -> Option<Self> {
        let (model, effort, tier) = match &*event.kind {
            "session.model_change" => {
                let change: event::ModelChange = event.data();
                (
                    change.new_model,
                    change.reasoning_effort,
                    change.context_tier,
                )
            }
            "session.start" | "session.resume" => {
                let start: event::Start = event.data();
                (
                    start.selected_model,
                    start.reasoning_effort,
                    start.context_tier,
                )
            }
            _ => return None,
        };
        Some(Self {
            model: model.filter(|model| !model.is_empty())?,
            effort,
            long_context: match tier.as_deref() {
                Some("long_context") => Some(true),
                Some("default") => Some(false),
                _ => None,
            },
        })
    }

    /// The same for a line of a log, about the conversation with the user.
    pub fn of_line(line: &[u8]) -> Option<Self> {
        let is_it = |start: &&str| line.starts_with(start.as_bytes());
        let event = STARTS.iter().any(is_it).then(|| Event::read(line).ok())??;
        Self::of(&event).filter(|_| event.agent.is_none())
    }

    /// The last one in a log. If it takes longer than this to find it, it's the first one.
    pub fn last_of(journal: &Journal, patience: Duration) -> Result<Option<Self>, JournalError> {
        let tail = Tail::new(journal)?;
        let is_it = |line: &[u8]| Self::of_line(line).is_some();
        let until = Instant::now() + patience;
        let found = match tail.find_before(None, &STARTS, is_it, until)? {
            None => tail.find_at_start(&STARTS, is_it)?,
            found => found,
        };
        Ok(found.and_then(|found| Self::of_line(&found.line)))
    }
}
