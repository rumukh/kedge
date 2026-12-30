//! What an automation does with a session.
//!
//! Everything in here can come again after a crash, with the same IDs. So it first looks what's there
//! already.

use std::{mem, path::PathBuf};

use ahp_types::{
    actions::{ChatIsReadChangedAction, StateAction},
    common::Uri,
    errors::{ahp_error_codes as ahp, json_rpc_error_codes as rpc},
    state::{MessageKind, ResponsePart, SessionStatus, Turn, TurnState},
};
use sepulkit_core::{
    agent::{Delivery, Event, Input, ModelChoice, Prompt, TurnEnd},
    id::{GrantId, PromptId},
};
use sepulkit_link::automations::is_nothing;
use sepulkit_store::StoreError;
use uuid::Uuid;

use super::{Actor, Create, carry_out::Trouble, open::Open, summary::RunOf};
use crate::{
    automations::{ARCHIVED, DELETED, End, News, Reporter, Why, end_of, first_line},
    names,
    rpc::Fault,
    show,
};

pub struct RunJob {
    /// The prompt of the run, and of its turn.
    pub prompt: PromptId,
    pub what: What,
    pub reporter: Reporter,
}

impl RunJob {
    /// Whoever wanted this run may not do that any more, or the session couldn't be imported.
    pub fn refuse(self, fault: &Fault) {
        if self.what.begins_work() {
            self.reporter.send(News::Refused(fault.message.clone()));
        }
    }
}

pub enum What {
    /// Gives the prompt to the session.
    Start {
        prompt: Box<Prompt>,
        /// If the session is only for this run.
        new: Option<Box<NewSession>>,
        /// See [`Marks::links`](super::summary::Marks::links).
        links: u32,
        /// Whether the session comes back from the archive for this. A reminder has to come in any
        /// case. What repeats stops there, because whoever has archived the session is done with it.
        brings_back: bool,
    },
    HowIsIt,
    /// Goes on after a failure.
    Resume,
    /// Ends the turn after its step, with this message.
    Halt(String),
    /// It won't go on by itself any more.
    GiveUp,
}

impl What {
    /// Whether an agent works because of this. All others may ask or stop a run.
    pub fn begins_work(&self) -> bool {
        matches!(self, Self::Start { .. } | Self::Resume)
    }
}

pub struct NewSession {
    pub name: String,
    pub title: String,
    pub folder: Option<PathBuf>,
    pub model: Option<ModelChoice>,
    pub automation: String,
    pub run: Uuid,
}

/// What an automation has to know about a session, or about the agent that sets it up.
pub struct About {
    /// Its URI. Agents only know its ID, and that's not always its name.
    pub session: Uri,
    pub folder: PathBuf,
    pub is_archived: bool,
    /// See [`Marks`](super::summary::Marks) for these two.
    pub zone: Option<String>,
    pub links: u32,
    /// The right with which somebody has started what the agent is doing.
    pub by: Option<GrantId>,
}

impl Actor {
    pub fn do_run(&mut self, job: RunJob) {
        // The next host does it.
        if self.host.stop.is_cancelled() {
            return;
        }
        let RunJob {
            prompt,
            what,
            reporter,
        } = job;
        let by = self.by;
        let news = match what {
            What::Start {
                prompt,
                new,
                links,
                brings_back,
            } => self.start_run(*prompt, new, links, brings_back),
            what => match self.open_for_run() {
                Ok(open) => match what {
                    What::Start { .. } | What::HowIsIt => open.how_is(prompt),
                    What::Resume => open.resume_run(prompt, by),
                    What::Halt(message) => {
                        open.report(Input::Halt {
                            turn: prompt,
                            message,
                        });
                        Vec::new()
                    }
                    What::GiveUp => {
                        open.give_up(prompt);
                        Vec::new()
                    }
                },
                Err(news) => news,
            },
        };
        news.into_iter().for_each(|news| reporter.send(news));
    }

    /// The error is what the automation has to hear. If the disk is full, that's nothing: the agent may
    /// still be at work, and the automation asks again in a while.
    fn open_for_run(&mut self) -> Result<&mut Open, Vec<News>> {
        if self.ending.is_none()
            && let Err(StoreError::Disk(problem)) = self.open_it()
        {
            tracing::warn!(session = %self.id, problem, "a run can't get at its session now");
            return Err(Vec::new());
        }
        self.open().map_err(|fault| vec![no_session(fault)])
    }

    fn start_run(
        &mut self,
        prompt: Prompt,
        new: Option<Box<NewSession>>,
        links: u32,
        brings_back: bool,
    ) -> Vec<News> {
        let (by, is_own) = (self.by, new.is_some());
        if let Some(new) = new {
            let created = self.create(Create {
                title: new.title,
                model: new.model,
                run: Some(RunOf {
                    automation: new.automation,
                    id: new.run,
                }),
                ..Create::new(new.name, new.folder)
            });
            match created {
                Ok(()) => {}
                Err(fault) if fault.code == ahp::SESSION_ALREADY_EXISTS => {}
                // As above.
                Err(fault) if fault.code == rpc::INTERNAL_ERROR => {
                    let problem = fault.message;
                    tracing::warn!(session = %self.id, problem, "a run can't get a session now");
                    return Vec::new();
                }
                Err(fault) => return vec![News::Refused(fault.message)],
            }
        }
        let open = match self.open_for_run() {
            Ok(open) => open,
            Err(news) => return news,
        };
        if open.knows(prompt.id) {
            return open.how_is(prompt.id);
        }
        let is_archived = open.is_archived();
        if is_archived && !brings_back {
            return vec![News::Gone(ARCHIVED.into())];
        }
        if open.waits_for_user() || open.waits_for_run() {
            // The user has to see what it waits for.
            if is_archived {
                open.set_archived(false);
            }
            return vec![News::Busy];
        }
        if is_archived {
            open.marks.archived_before_run = true;
            open.set_archived(false);
        }
        if !is_own {
            open.note_taken();
        }
        let id = prompt.id;
        match open.take_prompt(prompt, by) {
            Ok(_) => {}
            // It counts as soon as it's saved, and then it's known.
            Err(Trouble::NotSaved) => return vec![News::Busy],
            Err(Trouble::Refused(fault)) => return vec![News::Refused(fault.message)],
        }
        open.marks.links = links;
        open.marks_have_changed();
        open.how_is(id)
    }

    /// The next run has begun. If the user has seen what was here, and has done nothing with it, it
    /// goes out of their way.
    pub fn tidy_up(&mut self) {
        if let Ok(open) = self.open()
            && open.is_only_for_run()
            && open.marks.read
            && !open.is_archived()
        {
            open.set_archived(true);
        }
    }

    /// Whether nobody would miss it: there was nothing to report, and nobody has done anything here.
    pub fn is_forgettable(&mut self) -> bool {
        let open = self.open().ok();
        open.is_some_and(|open| open.is_only_for_run() && open.is_archived())
    }
}

fn no_session(fault: Fault) -> News {
    match fault.code {
        ahp::SESSION_NOT_FOUND => News::Gone(DELETED.into()),
        _ => News::Refused(fault.message),
    }
}

impl Open {
    pub fn about(&self) -> About {
        let agent = self.agent.agent();
        let mut grants = agent.grants().into_iter();
        About {
            session: self.session_uri.clone(),
            folder: self.agent.info().folder.clone(),
            is_archived: self.is_archived(),
            zone: self.marks.zone.clone(),
            links: self.marks.links,
            by: grants.find(|grant| agent.under_way(*grant).turn.is_some()),
        }
    }

    pub fn is_archived(&self) -> bool {
        SessionStatus(self.state.status).contains(SessionStatus::IsArchived)
    }

    /// Whether an automation has made this session, and the user hasn't done anything with it.
    pub fn is_only_for_run(&self) -> bool {
        self.marks.run.is_some() && !self.marks.taken
    }

    /// There's more in here now than the run that it was made for. So nothing of it goes by itself.
    pub fn note_taken(&mut self) {
        if self.is_only_for_run() {
            self.marks.taken = true;
            self.marks_have_changed();
        }
    }

    fn knows(&self, prompt: PromptId) -> bool {
        self.how_is(prompt) != [gone()]
    }

    /// Some prompts wait since the last turn was stopped or has failed. The user wanted to look at them
    /// first, and another prompt would start them, too.
    fn waits_for_user(&self) -> bool {
        let agent = self.agent.agent();
        let mut waiting = agent.waiting().iter();
        let is_note = |prompt: &Prompt| prompt.delivery == Delivery::Note;
        !agent.is_unfinished() && !waiting.all(is_note)
    }

    /// The last turn has failed because of an outage, and the run that it belongs to goes on by itself.
    /// Another prompt would put an end to that.
    fn waits_for_run(&self) -> bool {
        let last = self.chat.turns.last();
        let failed = last.filter(|turn| turn.state == TurnState::Error);
        failed.is_some_and(|turn| {
            let prompt = names::prompt_id(&turn.id);
            self.agent.agent().turn().is_none() && self.host.automations.reporter(prompt).is_some()
        })
    }

    /// What came of this prompt until now.
    pub fn how_is(&self, prompt: PromptId) -> Vec<News> {
        let agent = self.agent.agent();
        // It tells by itself what it costs.
        if agent.turn() == Some(prompt) || agent.waiting().iter().any(|it| it.id == prompt) {
            return vec![News::Given];
        }
        let turn = self.host.store.read(self.id);
        let turn = match turn.and_then(|reader| reader.turn(prompt)) {
            Ok(Some(turn)) => turn,
            Ok(None) => return vec![gone()],
            Err(error) => {
                // Somebody asks again.
                tracing::warn!(session = %self.id, %error, "couldn't find out how a run is");
                return Vec::new();
            }
        };
        let cost = turn.head.usage.cost.map_or(0, |cost| cost.nanos);
        let mut news = vec![News::Given, News::Cost(cost)];
        if let Some(ended) = &turn.head.ended {
            let shown = show::turn(self.id.into(), &turn);
            news.push(ended_with(&ended.end, &shown));
        }
        news
    }

    /// `by` is the right that the run has. Whoever loses it ends what goes on with it.
    fn resume_run(&mut self, prompt: PromptId, by: Option<GrantId>) -> Vec<News> {
        let agent = self.agent.agent();
        if agent.turn() == Some(prompt) {
            return Vec::new();
        }
        self.by = by;
        self.report(Input::Resume { turn: prompt });
        self.by = None;
        if self.agent.agent().turn() == Some(prompt) {
            return Vec::new();
        }
        // The user has gone on in another way.
        let how = End::Cancelled;
        let (said, is_quiet) = (String::new(), false);
        vec![News::Ended {
            how,
            said,
            is_quiet,
        }]
    }

    /// Whoever writes this prompt knows of everything that happens here. And what they call 9:00 is
    /// 9:00 in this time zone.
    pub fn note_zone(&mut self, action: &StateAction, zone: Option<&str>) {
        let is_prompt = matches!(
            action,
            StateAction::ChatTurnStarted(_) | StateAction::ChatPendingMessageSet(_)
        );
        if !is_prompt {
            return;
        }
        let zone = zone.map(str::to_owned).or(self.marks.zone.clone());
        let is_run = self.marks.run.is_some();
        let before = (self.marks.links, self.marks.taken, self.marks.zone.take());
        self.marks.links = 0;
        self.marks.taken |= is_run;
        self.marks.zone = zone;
        if before != (0, self.marks.taken, self.marks.zone.clone()) {
            self.marks_have_changed();
        }
    }

    /// A turn is about to start. If it's from an automation and there's nothing to report in the end,
    /// it's as if it had never been there.
    pub fn note_before_run(&mut self, turn: PromptId) {
        let is_run = self.host.automations.reporter(turn).is_some();
        let is_read = self.marks.read && self.marks.chat_read;
        self.marks.read_before_run = is_run.then_some(is_read);
    }

    pub fn tell_automation(&self, event: &Event) {
        let (prompt, news) = match event {
            Event::UsageChanged { turn, usage } => {
                let cost = usage.cost.map_or(0, |cost| cost.nanos);
                (turn, News::Cost(cost))
            }
            // The user has taken it back.
            Event::PromptRemoved { id, .. } => (id, gone()),
            _ => return,
        };
        if let Some(reporter) = self.host.automations.reporter(*prompt) {
            reporter.send(news);
        }
    }

    /// The user can stop waiting for it now. Each host says this once more when it starts, but they only
    /// have to hear it once.
    fn give_up(&mut self, prompt: PromptId) {
        if self.marks.read_before_run.take().is_none() {
            return;
        }
        self.marks_have_changed();
        let last = self.chat.turns.last();
        let is_last = last.is_some_and(|turn| names::prompt_id(&turn.id) == prompt);
        if is_last && self.agent.agent().turn().is_none() && self.marks.read {
            self.set_run_read(false);
        }
    }

    fn set_run_read(&mut self, is_read: bool) {
        self.set_read(is_read);
        let action = ChatIsReadChangedAction { is_read };
        self.tell_chat(StateAction::ChatIsReadChanged(action));
    }

    /// The last turn has ended. Whoever has started it wants to know, and maybe nobody else does.
    pub fn run_has_ended(&mut self, prompt: PromptId, end: &TurnEnd) {
        let Some(turn) = self.chat.turns.last() else {
            return;
        };
        if turn.message.origin.kind != MessageKind::Automation {
            return;
        }
        let news = ended_with(end, turn);
        let is_quiet = matches!(news, News::Ended { is_quiet: true, .. });
        let is_outage = matches!(
            &news,
            News::Ended {
                how: End::Failed {
                    why: Why::Outage,
                    ..
                },
                ..
            }
        );
        let reporter = self.host.automations.reporter(prompt);
        // It goes on by itself, maybe a few times. So nobody has to do anything about it.
        let goes_on = is_outage && reporter.is_some();
        if let Some(reporter) = reporter {
            reporter.send(news);
        }
        let (was_read, was_archived) = match goes_on {
            true => (self.marks.read_before_run, false),
            false => (
                self.marks.read_before_run.take(),
                mem::take(&mut self.marks.archived_before_run),
            ),
        };
        let is_own = self.is_only_for_run();
        if (is_quiet || goes_on) && (is_own || was_read == Some(true)) {
            self.set_run_read(true);
        }
        if is_quiet && (is_own || was_archived) {
            self.set_archived(true);
        }
    }
}

fn gone() -> News {
    News::Ended {
        how: End::Cancelled,
        said: String::new(),
        is_quiet: false,
    }
}

fn ended_with(end: &TurnEnd, turn: &Turn) -> News {
    let mut parts = turn.response_parts.iter().rev();
    let said = parts.find_map(|part| match part {
        ResponsePart::Markdown(text) if !text.content.trim().is_empty() => Some(&text.content),
        _ => None,
    });
    let said = said.map(String::as_str).unwrap_or_default();
    let how = end_of(end);
    News::Ended {
        is_quiet: how == End::Completed && is_nothing(said),
        said: match &how {
            // Whatever it has said before that, this is what matters.
            End::Failed {
                why: Why::Other,
                message,
            } => first_line(message),
            _ => first_line(said),
        },
        how,
    }
}
