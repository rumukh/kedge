//! Where it ends when agents give work to each other.
//!
//! An agent can start another one with `sepulkit`, send it a prompt, or set up an automation, and that
//! one can do the same. Every agent knows that another one could check its work, also the one that's
//! checking, and small models like to share theirs. Without a limit, that could go on all night until
//! the credits are gone.
//!
//! So there are two. An agent that was started by an agent can start another one, and that one can't
//! start any. And the session where the user has had the last word counts how often agents have given
//! work to each other since then. Beyond that, everything is refused, with a sentence that says what
//! to do instead. With the next word of the user, it begins anew. What all of them cost since then is
//! [somewhere else](super::together).
//!
//! This is for accidents. A program that talks to the host itself can claim what it likes.

use ahp_types::{errors::ahp_error_codes as ahp, state::MessageKind};
use sepulkit_core::{
    agent::{Left, ModelChoice},
    id::{ExecutionId, GrantId, PromptId, SessionId},
    message::{Author, UserMessage},
};
use sepulkit_link::extension::{self, Chain, FromAgent, Starter};
use serde_json::Value;

use super::{Actor, Job, open::Open};
use crate::{prompts, rpc::Fault, sources::origin};

/// The user's agent can start others, and those can have their work checked. Nobody needs more.
const MOST_LEVELS: u32 = 2;

/// This only ends what goes back and forth for ever. In good work that took days, it was a few hundred times.
const MOST_GIVEN: u32 = 1_000;

const TOO_DEEP: &str = "You can't start another agent. One has started you, and another one has \
                        started that one. So do this yourself. If somebody else should look at \
                        something, say so in your answer.";

const NOBODY_LEFT: &str = "The session where the user has said what they want doesn't exist any more. So \
                           ask them in your answer whether other agents should still work on this.";

/// An agent that gives work to somebody.
pub struct Giver {
    pub from: FromAgent,
    /// With which right it works itself. Whatever comes of this ends with that as well.
    pub by: Option<GrantId>,
}

/// An agent wants to give work to another one.
pub struct Wish {
    /// Whether it starts that one. An automation doesn't, not even in a new session: whoever has set it
    /// up goes on later.
    pub starts_agent: bool,
    /// Whether it counts. Otherwise this only finds out whether it's fine.
    pub counts: bool,
    /// Whoever gets it is on another device.
    pub is_elsewhere: bool,
    /// The run that it's for, if that's one of an automation. If that has reached its limit, its agent can't go
    /// on by giving its work to anybody else.
    pub work: Option<PromptId>,
    /// The call that it comes from.
    pub call: Option<ExecutionId>,
    /// Who wants that. `None` if it's the agent of the session that gets this.
    pub from: Option<Giver>,
    pub answer: Box<dyn FnOnce(Result<Giver, Fault>) + Send>,
}

impl Actor {
    /// This first comes to the session of the agent, and then to the one that counts.
    pub fn give_work(&mut self, mut wish: Wish) {
        let giver = match wish.from.take() {
            Some(giver) => Ok(giver),
            None => self.next_in_chain(&wish),
        };
        let giver = match giver {
            Ok(giver) => giver,
            Err(fault) => return (wish.answer)(Err(fault)),
        };
        let root = giver.from.chain.root.map(SessionId);
        if let Some(root) = root.filter(|root| *root != self.id) {
            wish.from = Some(giver);
            let host = &self.host;
            return host.sessions.send(host, root, Job::GiveWork(wish));
        }
        let counted = match root {
            Some(_) => self.open().and_then(|open| {
                open.count_work(wish.counts)?;
                if wish.counts && wish.is_elsewhere {
                    open.note_elsewhere(giver.from.chain.asked_in().map(SessionId));
                }
                Ok(())
            }),
            None => Ok(()),
        };
        (wish.answer)(match counted {
            Ok(()) => Ok(giver),
            Err(fault) if fault.code == ahp::SESSION_NOT_FOUND => Err(Fault::invalid(NOBODY_LEFT)),
            Err(fault) => Err(fault),
        });
    }

    /// A command of this agent wants to ask a model something. Gives the model of the session, or `None` if
    /// there's no such session.
    pub fn may_ask(&mut self, work: Option<PromptId>) -> Result<Option<ModelChoice>, Fault> {
        self.is_within_limit(work)?;
        match self.open() {
            Ok(open) => Ok(Some(open.current_model())),
            Err(fault) if fault.code == ahp::SESSION_NOT_FOUND => Ok(None),
            Err(fault) => Err(fault),
        }
    }

    /// Fails if this is for a run of an automation that has reached its limit.
    fn is_within_limit(&mut self, work: Option<PromptId>) -> Result<(), Fault> {
        let limit = work.and_then(|work| match self.open() {
            Ok(open) => open.limit_of(work),
            Err(_) => self.host.automations.limit_of(work),
        });
        match limit {
            Some(limit) => Err(Fault::invalid(&*limit.message)),
            None => Ok(()),
        }
    }

    /// What the agent of this session passes on.
    fn next_in_chain(&mut self, wish: &Wish) -> Result<Giver, Fault> {
        let (id, starts_agent) = (self.id, wish.starts_agent);
        self.is_within_limit(wish.work)?;
        let open = match self.open() {
            Ok(open) => open,
            // Somebody tries out another Sepulkit, for example, and the agent is from the usual one.
            // Nobody here knows how far it has gone, so this is where it ends.
            Err(fault) if fault.code == ahp::SESSION_NOT_FOUND => {
                let from = FromAgent {
                    chain: Chain {
                        level: MOST_LEVELS,
                        ..Chain::default()
                    },
                    ..FromAgent::default()
                };
                return Ok(Giver { from, by: None });
            }
            Err(fault) => return Err(fault),
        };
        let own = open.marks.chain.unwrap_or_default();
        if starts_agent && own.level >= MOST_LEVELS {
            return Err(Fault::invalid(TOO_DEEP));
        }
        let root = own.root.or(Some(id.0));
        let asked_in = open.marks.asked_in.unwrap_or(id).0;
        let from = FromAgent {
            starter: Starter {
                session: Some(open.session_uri.clone()),
                title: open.agent.info().title.clone(),
            },
            chain: Chain {
                root,
                level: own.level + u32::from(starts_agent),
                asked_in: Some(asked_in).filter(|it| root != Some(*it)),
            },
            source: origin(&open.agent.agent().model().model).map(str::to_owned),
        };
        let by = open.right_of_agent(wish.call);
        Ok(Giver { from, by })
    }
}

impl Open {
    fn count_work(&mut self, counts: bool) -> Result<(), Fault> {
        let given = self.marks.given;
        if given >= MOST_GIVEN {
            tracing::warn!(session = %self.id, given, "agents have given each other too much work");
            let given = extension::grouped(given as usize);
            return Err(Fault::invalid(format!(
                "Agents have given work to each other {given} times without a word from the user. So \
                 nothing more starts until they say something. Ask them in your answer whether this \
                 should go on, and say what's left to do."
            )));
        }
        if counts {
            self.marks.given += 1;
            self.marks_have_changed();
        }
        Ok(())
    }

    /// Somebody writes a prompt for this session.
    pub fn has_heard_from(&mut self, whom: &MessageKind) {
        if *whom != MessageKind::Agent {
            self.user_has_spoken();
        }
    }

    /// A turn is about to start, and that's before the session counts as new. If another agent has asked
    /// for it, the user only waits for its end if there's something else in here that they haven't seen,
    /// or that still goes on. If it's about the run of an automation that belongs here, its result is for
    /// them.
    pub fn note_who_waits(&mut self, prompt: &UserMessage, extra: &Value, work: Option<PromptId>) {
        let known = self.marks.for_agents;
        let is_run = work.is_some_and(|work| self.has_prompt(work));
        let for_agents = match prompts::is_from_agent(extra) {
            true => {
                let has_seen_all = self.marks.read || self.chat.turns.is_empty();
                let goes_on = self.agent.agent().left_by(None) != Left::Nothing;
                !is_run && (known || has_seen_all && !goes_on)
            }
            // It goes on with what was there before.
            false => known && prompt.author == Author::Sepulkit,
        };
        if known != for_agents {
            self.marks.for_agents = for_agents;
            self.marks_have_changed();
        }
    }

    /// They know what's going on here, so agents can give work to each other again.
    pub fn user_has_spoken(&mut self) {
        self.begin_to_count();
        if self.marks.chain.take().is_some() || self.marks.given > 0 {
            self.marks.given = 0;
            self.marks_have_changed();
        }
    }
}
