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
use sepulkit_link::automations::{Waits, is_nothing};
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
            self.reporter.send(refused(fault));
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
    Resume {
        /// As above.
        brings_back: bool,
    },
    /// Ends the turn after its step, with this message.
    Halt(String),
    /// It won't go on by itself any more.
    GiveUp,
}

impl What {
    /// Whether an agent works because of this. All others may ask or stop a run.
    pub fn begins_work(&self) -> bool {
        matches!(self, Self::Start { .. } | Self::Resume { .. })
    }
}

pub struct NewSession {
    pub name: String,
    pub title: String,
    pub folder: Option<PathBuf>,
    pub model: Option<ModelChoice>,
    pub automation: String,
    pub run: Uuid,
    /// Nobody has written anything there yet, so it goes by the clock of the automation.
    pub zone: String,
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
                    What::Resume { brings_back } => open.resume_run(prompt, by, brings_back),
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

    /// The error is what the automation has to hear.
    fn open_for_run(&mut self) -> Result<&mut Open, Vec<News>> {
        if self.ending.is_none()
            && let Err(error @ (StoreError::Disk(_) | StoreError::AlreadyOpen)) = self.open_it()
        {
            tracing::warn!(session = %self.id, %error, "a run can't get at its session now");
            return Err(vec![News::Trouble(error.to_string())]);
        }
        self.open().map_err(|fault| match fault.code {
            ahp::SESSION_NOT_FOUND => vec![News::Gone(DELETED.into())],
            _ => vec![News::Refused(fault.message)],
        })
    }

    fn start_run(
        &mut self,
        prompt: Prompt,
        new: Option<Box<NewSession>>,
        links: u32,
        brings_back: bool,
    ) -> Vec<News> {
        let by = self.by;
        let run = new.as_ref().map(|new| RunOf {
            automation: new.automation.clone(),
            id: new.run,
        });
        if let Some(new) = new {
            let created = self.create(Create {
                title: new.title,
                model: new.model,
                run: run.clone(),
                zone: Some(new.zone),
                ..Create::new(new.name, new.folder)
            });
            match created {
                Ok(()) => {}
                Err(fault) if fault.code == ahp::SESSION_ALREADY_EXISTS => {}
                Err(fault) => return vec![refused(&fault)],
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
        let waits = match (open.waits_for_user(), open.waits_for_run()) {
            (true, _) => Some(Waits::User),
            (_, true) => Some(Waits::Trouble),
            _ => None,
        };
        if let Some(waits) = waits {
            // The user has to see what it waits for.
            if is_archived {
                open.set_archived(false);
            }
            return vec![News::Busy(waits)];
        }
        if is_archived {
            open.marks.archived_before_run = true;
            open.set_archived(false);
        }
        match run {
            // The last host may have died before it could save that.
            Some(run) if !open.marks.taken => open.marks.run = Some(run),
            Some(_) => {}
            None => open.note_taken(),
        }
        open.marks.links = links;
        // If the host dies after the prompt is saved, nobody comes here again.
        if !open.save_marks() {
            return vec![not_taken(Trouble::NotSaved)];
        }
        let id = prompt.id;
        match open.take_prompt(prompt, by) {
            Ok(_) => open.how_is(id),
            Err(trouble) => vec![not_taken(trouble)],
        }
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

/// If the disk is full, for example, that's no reason to give up a run.
fn refused(fault: &Fault) -> News {
    match fault.code {
        rpc::INTERNAL_ERROR => News::Trouble(fault.message.clone()),
        _ => News::Refused(fault.message.clone()),
    }
}

fn not_taken(trouble: Trouble) -> News {
    match trouble {
        Trouble::Refused(fault) => refused(&fault),
        // It counts as soon as it is, and then the session knows it.
        Trouble::NotSaved => News::Trouble("Its session can't be saved at the moment.".into()),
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
            self.agent.agent().turn().is_none() && self.host.automations.is_under_way(prompt)
        })
    }

    /// A turn has ended. If the next one doesn't start by itself, the runs that wait for that should say
    /// so.
    pub fn tell_waiting_runs(&self) {
        if !self.waits_for_user() {
            return;
        }
        for prompt in self.agent.agent().waiting() {
            if let Some(reporter) = self.host.automations.reporter(prompt.id) {
                reporter.send(News::Given(Some(Waits::User)));
            }
        }
    }

    /// What came of this prompt until now.
    pub fn how_is(&self, prompt: PromptId) -> Vec<News> {
        let agent = self.agent.agent();
        // It tells by itself what it costs.
        if agent.turn() == Some(prompt) {
            return vec![News::Given(None)];
        }
        if agent.waiting().iter().any(|it| it.id == prompt) {
            let waits = match self.waits_for_user() {
                true => Waits::User,
                false => Waits::Turn,
            };
            return vec![News::Given(Some(waits))];
        }
        let turn = self.host.store.read(self.id);
        let turn = match turn.and_then(|reader| reader.turn(prompt)) {
            Ok(Some(turn)) => turn,
            Ok(None) => return vec![gone()],
            Err(error) => {
                tracing::warn!(session = %self.id, %error, "couldn't find out how a run is");
                return vec![News::Trouble(error.to_string())];
            }
        };
        let cost = turn.head.usage.cost.map_or(0, |cost| cost.nanos);
        let mut news = vec![News::Cost(cost)];
        if let Some(ended) = &turn.head.ended {
            let shown = show::turn(self.id.into(), &turn);
            news.push(ended_with(&ended.end, &shown));
        }
        news
    }

    /// `by` is the right that the run has. Whoever loses it ends what goes on with it.
    fn resume_run(
        &mut self,
        prompt: PromptId,
        by: Option<GrantId>,
        brings_back: bool,
    ) -> Vec<News> {
        if self.agent.agent().turn() == Some(prompt) {
            return vec![News::Given(None)];
        }
        if self.is_archived() {
            // Whoever has archived it is done with it.
            match self.marks.run.is_some() {
                _ if brings_back => self.set_archived(false),
                true => return vec![gone()],
                false => return vec![News::Gone(ARCHIVED.into())],
            }
        }
        self.by = by;
        let taken = self.pass_on(Input::Resume { turn: prompt });
        self.by = None;
        vec![match taken {
            Ok(_) => News::Given(None),
            Err(Trouble::Refused(fault)) if fault.code != rpc::INTERNAL_ERROR => {
                // The user has gone on in another way.
                gone()
            }
            Err(trouble) => not_taken(trouble),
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
            // Maybe it has waited, or somebody has taken it up again after a failure.
            Event::TurnStarted { turn, .. } | Event::TurnResumed { turn } => {
                (turn, News::Given(None))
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
