//! What an automation does with a session.
//!
//! Each run is a [work](Prompt::work) of its own: the turn of its prompt, and all others that follow
//! because something has ended which it had left [in the background](super::background). The agent keeps
//! that apart from everything else in here. So this only has to say where it is with each of them.
//!
//! The agent of a run can give some of its work to the one of another session, and that belongs to the same
//! run. How the run ends is up to the session where it has begun, its home. The other one only tells what it
//! costs and whether something still goes on there.
//!
//! Whatever an automation wants can come again after a crash, with the same IDs. So it first looks what's
//! there already.

use std::{mem, path::PathBuf};

use ahp_types::{
    actions::{ChatIsReadChangedAction, StateAction},
    common::Uri,
    errors::{ahp_error_codes as ahp, json_rpc_error_codes as rpc},
    state::{ModelSelection, ResponsePart, SessionStatus, Turn, TurnState},
};
use sepulkit_core::{
    agent::{Delivery, Event, Input, Left, Prompt, Status, Stopped, TurnEnd, TurnHead},
    id::{ExecutionId, GrantId, PromptId, SessionId},
    message::Usage,
    tool::Background,
};
use sepulkit_link::{
    automations::{RunEnd, RunResult, Waits, is_nothing},
    extension::Chain,
};
use sepulkit_store::{Care, Reader, Store, StoreError};
use serde_json::Value;
use uuid::Uuid;

use super::{
    Actor, Create, Ending, Which,
    allow_all::SetUpIn,
    carry_out::Trouble,
    open::Open,
    sent::SentFrom,
    summary::{self, RunOf, Unseen},
    together,
};
use crate::{
    automations::{
        ARCHIVED, Cost, DELETED, End, News, Reached, Reporter, Whereabouts, Why, end_of, first_line,
    },
    names, notices, prompts,
    rpc::Fault,
    show,
};

/// How many turns to read at a time when looking for those of a run.
const PAGE: usize = 50;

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
    },
    HowIsIt,
    /// Goes on after a failure.
    Resume {
        /// The automation.
        name: String,
        /// See [`prompts::brings_back`].
        brings_back: bool,
    },
    /// It has used up what it may cost. Its turn ends after its step, and none that something in the
    /// background would start later gets to the model.
    Halt(Reached),
    /// It may cost more now, so that doesn't count any more. For the run itself, there's [`What::Resume`].
    Lift {
        /// The automation. With this, another agent goes on that had to stop here because of the limit.
        name: Option<String>,
    },
    /// It won't go on by itself any more.
    GiveUp,
}

impl What {
    /// Whether an agent works because of this. All others may ask or stop a run.
    pub fn begins_work(&self) -> bool {
        matches!(
            self,
            Self::Start { .. } | Self::Resume { .. } | Self::Lift { .. }
        )
    }
}

pub struct NewSession {
    pub name: String,
    pub title: String,
    pub folder: Option<PathBuf>,
    pub model: Option<ModelSelection>,
    /// See [`Automation::source`](crate::automations::Automation::source).
    pub source: Option<String>,
    pub automation: String,
    pub run: Uuid,
    pub set_up_in: SetUpIn,
    /// See [`Run::was_in`](crate::automations::Run::was_in).
    pub was_in: Option<String>,
    /// Nobody has written anything there yet, so it goes by the clock of the automation.
    pub zone: String,
    /// See [`Marks`](super::summary::Marks) for these two.
    pub chain: Option<Chain>,
    pub sent_from: Option<SentFrom>,
}

/// The run of an automation that something in this session is for.
pub struct OpenRun {
    /// The ID of its prompt.
    work: PromptId,
    /// What the automation knows. `None` if it hasn't heard anything yet.
    told: Option<Phase>,
    /// Whether its prompt has come here. Otherwise, its agent has given some of its work to this one.
    is_home: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// One of its turns is running.
    Works,
    Waits(Waits),
    Over {
        /// Whether it `leaves` something there that does nothing. Its agent doesn't wait for that any
        /// more, but if it ends one day, the run goes on.
        leaves: bool,
    },
    /// Its last turn has failed, or the model didn't want to help. It can go on, but not by itself.
    BrokenOff,
}

impl Phase {
    /// Whether anything of it goes on or may do so by itself.
    fn goes_on(self) -> bool {
        !matches!(self, Self::Over { leaves: false } | Self::BrokenOff)
    }

    fn is_over(self) -> bool {
        matches!(self, Self::Over { .. } | Self::BrokenOff)
    }
}

impl Cost {
    /// What this turn has cost until now, in this session.
    fn of_turn(session: SessionId, turn: PromptId, usage: &Usage) -> Self {
        Self::new(session, turn, usage.cost.unwrap_or(together::NOTHING))
    }

    fn into_news(self, is_late: bool) -> News {
        News::Cost {
            turn: self.turn,
            cost: self.price(),
            is_late,
        }
    }
}

/// What an automation has to know about a session, or about the agent that sets it up.
pub struct About {
    /// Its URI. Agents only know its ID, and that's not always its name.
    pub session: Uri,
    pub folder: PathBuf,
    pub is_archived: bool,
    /// See [`Marks::zone`](super::summary::Marks::zone).
    pub zone: Option<String>,
    /// The right with which somebody has started what the agent is doing.
    pub by: Option<GrantId>,
    /// Nobody is asked before its calls.
    pub allows_all: bool,
    /// The ID of its model.
    pub model: String,
}

impl Actor {
    pub fn do_run(&mut self, job: RunJob) {
        // The next host does it.
        if self.host.stop.is_cancelled() {
            return;
        }
        // Once this session has gone, whoever asks hears that. Its agent may still take a while to stop, and before the
        // end, no automation knows where it has worked.
        if matches!(self.ending, Some((Ending::Delete { .. }, _))) {
            return;
        }
        let RunJob {
            prompt,
            what,
            reporter,
        } = job;
        let by = self.by;
        let news = match what {
            What::Start { prompt, new } => self.start_run(*prompt, new),
            what => match self.open_for_run() {
                Ok(open) => match what {
                    What::Start { .. } | What::HowIsIt => open.how_is(prompt),
                    What::Resume { name, brings_back } => {
                        open.resume_run(prompt, &name, by, brings_back)
                    }
                    What::Halt(limit) => {
                        open.halt(prompt, limit);
                        Vec::new()
                    }
                    What::Lift { name } => {
                        open.lift(prompt);
                        match name.filter(|_| !open.has_prompt(prompt)) {
                            None => Vec::new(),
                            Some(name) => open.resume_run(prompt, &name, by, false),
                        }
                    }
                    What::GiveUp => {
                        open.give_up(prompt);
                        Vec::new()
                    }
                },
                Err(news) => news,
            },
        };
        // The last host may have died before it could save that.
        if let Some(open) = &mut self.open {
            open.note_result(&news);
        }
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

    fn start_run(&mut self, prompt: Prompt, new: Option<Box<NewSession>>) -> Vec<News> {
        let by = self.by;
        let run = new.as_ref().map(|new| RunOf {
            automation: new.automation.clone(),
            id: new.run,
        });
        let zone = new.as_ref().map(|new| new.zone.clone());
        let chain = new.as_ref().and_then(|new| new.chain);
        let sent_from = new.as_ref().and_then(|new| new.sent_from.clone());
        let like = new.as_ref();
        let like = like.map(|new| {
            let host = &self.host;
            let was_in = new.was_in.as_deref();
            host.like_agent(&new.automation, &new.set_up_in, was_in, by)
        });
        let like = like.unwrap_or_default();
        if let Some(new) = new {
            // If this is from a chat that's gone, or if somebody has tidied up, that's no reason to fail.
            let folder = new.folder.as_deref();
            let made = folder.map(|folder| self.host.chats.make_again(folder));
            if let Err(error) = made.transpose() {
                return vec![News::Trouble(format!("Its folder can't be made: {error}."))];
            }
            let model = new.model.as_ref();
            let model = model.map(|model| self.host.choose_model(model, None));
            let model = match model.transpose() {
                Ok(model) => model.map_or(Which::LastOf(new.source), Which::This),
                // The session says so. If somebody lets it go on there all the same, that's with another one.
                Err(_) if prompt.missing.is_some() => Which::Last,
                Err(fault) => return vec![refused(&fault)],
            };
            let created = self.create(Create {
                may_lack_folder: prompt.missing.is_some(),
                title: new.title,
                model,
                run: run.clone(),
                zone: Some(new.zone),
                chain,
                sent_from: new.sent_from,
                like: like.clone(),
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
        if open.has_prompt(prompt.id) {
            return open.how_is(prompt.id);
        }
        let is_archived = open.is_archived();
        if is_archived && !prompts::brings_back(&prompt.extra) {
            return vec![News::Gone(ARCHIVED.into())];
        }
        // If something is missing, no model is asked, so the user can hear of that today.
        let is_at_limit =
            prompt.missing.is_none() && open.host.automations.limit_of(prompt.id).is_some();
        if is_at_limit || open.waits_for_run() {
            return vec![News::Busy];
        }
        if is_archived {
            open.bring_back();
        }
        match run {
            // The last host may have died before it could save that.
            Some(run) if !open.marks.taken => {
                open.marks.run = Some(run);
                open.marks.zone = open.marks.zone.take().or(zone);
                open.marks.chain = open.marks.chain.or(chain);
                open.marks.sent_from = open.marks.sent_from.take().or(sent_from);
                open.take_along(like);
            }
            Some(_) => {}
            None => open.note_taken(),
        }
        if prompt.missing.is_some() {
            // It fails at once, so there's something to see. If the host dies right after that, the next one has to
            // know that, too.
            open.set_read(false);
        }
        // If the host dies after the prompt is saved, nobody comes here again. They're on the disk with the prompt.
        if !open.save_marks(Care::Quick) {
            return vec![not_taken(Trouble::NotSaved)];
        }
        let id = prompt.id;
        match open.take_prompt(prompt, by) {
            Ok(_) => open.how_is(id),
            Err(trouble) => vec![not_taken(trouble)],
        }
    }

    /// The next run has begun. If the user has seen what was here, or it's outdated, and they've done nothing
    /// with it, it goes out of their way.
    pub fn tidy_up(&mut self, is_outdated: bool) {
        if let Ok(open) = self.open()
            && open.is_only_for_run()
            && (open.marks.read || is_outdated)
            && !open.is_archived()
        {
            open.put_away();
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
        ahp::PERMISSION_DENIED => News::TakenBack,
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
    /// `call` is what wants to know that, if it's an agent.
    pub fn about(&self, call: Option<ExecutionId>) -> About {
        About {
            session: self.session_uri.clone(),
            folder: self.agent.info().folder.clone(),
            is_archived: self.is_archived(),
            zone: self.marks.zone.clone(),
            by: self.right_of_agent(call),
            allows_all: self.allowed.is_some(),
            model: self.agent.agent().model().model.clone(),
        }
    }

    pub fn is_archived(&self) -> bool {
        SessionStatus(self.state.status).contains(SessionStatus::IsArchived)
    }

    /// Whether an automation has made this session, and the user hasn't done anything with it.
    pub fn is_only_for_run(&self) -> bool {
        self.marks.is_only_for_run()
    }

    /// What comes of the run that this session was made for stays with it, because its automation may be gone right
    /// after that. If the host dies at that very moment, clients only know when the run was.
    fn note_result(&mut self, news: &[News]) {
        let result = news.iter().find_map(|news| match news {
            News::Ended { how, said, .. } => result_of(how, said),
            News::TakenBack => result_of(&End::Cancelled, ""),
            _ => None,
        });
        let is_new = result.is_some() && result != self.marks.run_result;
        if is_new && self.is_only_for_run() {
            self.marks.run_result = result;
            self.marks_have_changed();
        }
    }

    /// There's more in here now than the run that it was made for. So nothing of it goes by itself.
    pub fn note_taken(&mut self) {
        let is_only_for_run = self.is_only_for_run();
        if is_only_for_run || self.marks.archive_later {
            self.marks.taken |= is_only_for_run;
            self.marks.archive_later = false;
            self.marks_have_changed();
        }
    }

    /// The last turn has failed because of an outage, and the run that it belongs to goes on by itself. The
    /// next one couldn't reach the model either.
    fn waits_for_run(&self) -> bool {
        let goes_on = |work| self.has_prompt(work) && self.host.automations.is_under_way(work);
        self.failed_run().is_some_and(goes_on)
    }

    /// The run whose turn was the last one here, if that has failed and can be resumed.
    pub fn failed_run(&self) -> Option<PromptId> {
        self.agent.agent().failed().and_then(|(_, work)| work)
    }

    /// Where a run is now.
    fn phase_of(&self, work: PromptId) -> Phase {
        let agent = self.agent.agent();
        if agent.work_of_turn() == Some(Some(work)) {
            return Phase::Works;
        }
        if agent.is_broken_off(Some(work)) {
            return Phase::BrokenOff;
        }
        // The prompt of the run, what another agent has said that works for it, or the end of a task.
        let waiting = agent.waiting().iter();
        let (notes, prompts): (Vec<&Prompt>, Vec<&Prompt>) = waiting
            .filter(|prompt| prompt.work == Some(work))
            .partition(|prompt| prompt.delivery.is_note());
        match agent.left_by(Some(work)) {
            _ if !prompts.is_empty() => Phase::Waits(Waits::Turn),
            // It could go on, but the agent is still busy with something else.
            Left::Awaited if !notes.is_empty() && agent.turn().is_some() => {
                Phase::Waits(Waits::Turn)
            }
            Left::Awaited => Phase::Waits(Waits::Command),
            left => Phase::Over {
                leaves: left != Left::Nothing,
            },
        }
    }

    /// What repeats here only goes on as long as the user wants this session. This comes last, because if the
    /// host dies right after it, the next one goes by what's saved here.
    pub fn tell_automations(&mut self, to: Whereabouts) {
        // What the automations save is in another file, so this has to be on the disk first.
        if self.marks_due.is_some() || self.agent.is_at_risk() {
            self.save_marks(Care::Sync);
        }
        if let Some(names::Channel::Session(name)) = names::Channel::parse(&self.session_uri) {
            self.host.automations.has_moved(name, to);
        }
    }

    /// The user is done with this session, or wants it back, and what repeats here follows that. Its prompt
    /// may just be waiting here for the end of a turn. A reminder comes all the same, and brings the session
    /// back.
    pub fn user_has_moved_it(&mut self, is_archived: bool) -> Result<(), Fault> {
        self.save_decision(|marks| {
            // They've decided about it, so it stays where it is now.
            marks.archived_before_run = false;
            marks.brought_back = false;
            marks.archive_later = false;
            marks.archived = Some(is_archived);
        })?;
        self.show_archived(is_archived);
        self.tell_automations(match is_archived {
            true => Whereabouts::InArchive,
            false => Whereabouts::InList,
        });
        self.look_at_keeping();
        if !is_archived {
            return Ok(());
        }
        let waiting = self.agent.agent().waiting().iter();
        let runs = waiting.filter(|prompt| {
            prompt.work == Some(prompt.id) && !prompts::brings_back(&prompt.extra)
        });
        for run in runs.map(|prompt| prompt.id).collect::<Vec<_>>() {
            self.tell(run, News::Gone(ARCHIVED.into()));
            self.report(Input::RemovePrompt(run));
        }
        Ok(())
    }

    /// The user has put it into the archive, but this has to come all the same.
    fn bring_back(&mut self) {
        self.marks.archived_before_run = true;
        self.set_archived(false);
    }

    /// There's something to see, so the user finds it in the list, and decides about what repeats here.
    fn show_it(&mut self) {
        if self.marks.archived_before_run && !mem::replace(&mut self.marks.brought_back, true) {
            self.marks_have_changed();
            self.tell_automations(Whereabouts::BroughtBack);
        }
    }

    /// From now on, it doesn't go into the archive by itself any more.
    pub fn stay_in_list(&mut self) {
        self.show_it();
        (self.marks.archived_before_run, self.marks.archive_later) = (false, false);
        self.marks_have_changed();
    }

    /// Into the archive with this session. That would end what goes on in its background, so it waits
    /// for that, and for whatever somebody still wants here.
    fn put_away(&mut self) {
        let agent = self.agent.agent();
        let has_to_wait = !agent.is_done() || !agent.background().is_empty();
        self.marks.archive_later = has_to_wait;
        self.marks.archived_before_run &= has_to_wait;
        let was_brought_back = mem::take(&mut self.marks.brought_back);
        match has_to_wait {
            true => self.marks_have_changed(),
            false => self.set_archived(true),
        }
        if was_brought_back {
            self.tell_automations(Whereabouts::InArchive);
        }
    }

    /// Its agent is about to go on, and nothing of a run may do so that has reached its limit. The automation
    /// says that as well, but if the host has just started, the model would have been asked by then. Blocks
    /// for a moment.
    pub fn look_at_limits(&mut self) {
        let works = self.agent.agent().works();
        if works.is_empty() {
            return;
        }
        self.host.automations.shown.wait();
        for work in works {
            let (costs, limit) = self.look_at_limit(work);
            // The automation hears this before anything else. Otherwise, it would think that somebody has
            // raised a limit that it doesn't know to be reached.
            for cost in costs {
                self.tell(work, cost.into_news(false));
            }
            if let Some(limit) = limit {
                self.halt(work, limit);
            }
        }
    }

    /// Why nobody may go on with this work today, if that's so. Blocks for a moment.
    pub fn limit_of(&self, work: PromptId) -> Option<Reached> {
        self.host.automations.shown.wait();
        self.look_at_limit(work).1
    }

    /// The same, with what the work has cost here. Its automation may not know all of that yet, because it
    /// can't save it, or the last host has died before it could.
    fn look_at_limit(&self, work: PromptId) -> (Vec<Cost>, Option<Reached>) {
        let costs = self.costs_of(work).unwrap_or_default();
        let limit = self.host.automations.limit_with(work, &costs);
        (costs, limit)
    }

    /// The last reply may have used up the rest of a limit. Its automation says so, too, but only after it has
    /// saved that, and by then, the model may have been asked once more.
    pub fn look_at_new_cost(&mut self) {
        if let Some((work, cost)) = self.new_cost.take()
            && !self.halts.contains_key(&work)
            && let Some(limit) = self.host.automations.limit_with(work, &[cost])
        {
            self.halt(work, limit);
        }
    }

    /// A turn of this work has cost something more after its end, for example because a command goes on in the
    /// background and has asked a model something. That's in what the turn has cost, but so far, no automation
    /// has heard of it.
    pub fn has_spent_later(&mut self, work: Option<PromptId>) {
        let Some(work) = work else { return };
        let (costs, limit) = self.look_at_limit(work);
        for cost in costs {
            self.tell(work, cost.into_news(true));
        }
        if let Some(limit) = limit.filter(|_| !self.halts.contains_key(&work)) {
            self.halt(work, limit);
        }
    }

    fn costs_of(&self, work: PromptId) -> Result<Vec<Cost>, StoreError> {
        costs_of(&self.host.store, self.id, work)
    }

    /// This work may not cost anything more today.
    fn halt(&mut self, work: PromptId, limit: Reached) {
        let message = limit.message.to_string();
        self.halts.insert(work, limit);
        self.report(Input::Halt { work, message });
    }

    fn lift(&mut self, work: PromptId) {
        self.halts.remove(&work);
        self.report(Input::Lift { work });
    }

    /// A session can stay open for days, and nobody tells it that a new one has begun.
    pub fn lift_old_limits(&mut self) {
        if self.halts.is_empty() {
            return;
        }
        let now = self.host.automations.now();
        let old = self.halts.iter().filter(|(_, limit)| now >= limit.until);
        for work in old.map(|(work, _)| *work).collect::<Vec<_>>() {
            self.lift(work);
        }
    }

    /// Why this turn can't be resumed now, if it's one of a run and that has reached its limit.
    pub fn may_resume(&self, turn: PromptId) -> Result<(), Fault> {
        let failed = self.agent.agent().failed();
        let failed = failed.filter(|(failed, _)| *failed == turn);
        let Some(work) = failed.and_then(|(_, work)| work) else {
            return Ok(());
        };
        let limit = self.limit_of(work);
        limit.map_or(Ok(()), |limit| Err(Fault::invalid(limit.refusal())))
    }

    /// For a session that was just opened.
    pub fn find_runs(&mut self) {
        let agent = self.agent.agent();
        let running = agent.work_of_turn().flatten();
        self.work = running.or_else(|| self.failed_run());
        for work in self.agent.agent().works() {
            self.find_run(work);
        }
    }

    fn find_run(&mut self, work: PromptId) -> &mut OpenRun {
        let known = self.open_runs.iter().position(|run| run.work == work);
        let at = known.unwrap_or_else(|| {
            let is_home = self.has_prompt(work);
            self.open_runs.push(OpenRun {
                work,
                told: None,
                is_home,
            });
            self.open_runs.len() - 1
        });
        &mut self.open_runs[at]
    }

    /// What came of this prompt until now.
    pub fn how_is(&self, work: PromptId) -> Vec<News> {
        let phase = self.phase_of(work);
        let mut waiting = self.agent.agent().waiting().iter();
        if waiting.any(|prompt| prompt.id == work) {
            return self.news_of(work, phase);
        }
        let costs = match self.costs_of(work) {
            Ok(costs) => costs.into_iter(),
            Err(error) => return vec![self.trouble(&error)],
        };
        let costs: Vec<News> = costs.map(|cost| cost.into_news(false)).collect();
        let news = match self.has_prompt(work) && !costs.is_empty() {
            true => self.news_of(work, phase),
            // It has begun in another session, or it was never here.
            false => vec![News::Leaves(phase.goes_on()), gone()],
        };
        costs.into_iter().chain(news).collect()
    }

    /// The same without what it has cost.
    fn news_of(&self, work: PromptId, phase: Phase) -> Vec<News> {
        match phase {
            Phase::Works => return vec![News::By(self.right_of_turn()), News::Given(None)],
            Phase::Waits(waits) => return vec![News::Given(Some(waits))],
            Phase::Over { .. } | Phase::BrokenOff => {}
        }
        let leaves = phase.goes_on();
        let end = self.end_of_run(work).unwrap_or_else(|error| {
            // Somebody asks again in a while.
            Some(self.trouble(&error))
        });
        let end = end.unwrap_or_else(gone);
        vec![News::Leaves(leaves), end]
    }

    fn trouble(&self, error: &StoreError) -> News {
        tracing::warn!(session = %self.id, %error, "couldn't find out how a run is");
        News::Trouble(error.to_string())
    }

    /// `None` if it was never here, or if its prompt was taken back.
    fn end_of_run(&self, work: PromptId) -> Result<Option<News>, StoreError> {
        let reader = self.host.store.read(self.id)?;
        let last = turns_of(&reader, work)?.pop();
        let turn = last.map(|head| reader.turn(head.id)).transpose()?.flatten();
        Ok(turn.and_then(|turn| {
            let end = &turn.head.ended.as_ref()?.end;
            let is_broken_off = self.agent.agent().is_broken_off(Some(work));
            Some(match end {
                // Otherwise, nobody could have let it go on.
                TurnEnd::Failed(_) | TurnEnd::Refused if !is_broken_off => News::TakenOver,
                TurnEnd::Completed => match self.stopped_task(work) {
                    Some(Stopped::NoRight) => News::TakenBack,
                    Some(_) => gone(),
                    None => ended_with(end, &show::turn(self.id.into(), &turn)),
                },
                end => ended_with(end, &show::turn(self.id.into(), &turn)),
            })
        }))
    }

    /// Why something in the background was stopped that this run was waiting for, if that's so. So nothing
    /// comes of it any more.
    fn stopped_task(&self, work: PromptId) -> Option<Stopped> {
        let mut notes = self.agent.agent().waiting().iter();
        notes.find_map(|note| {
            let ended = note.ended.as_ref()?;
            let is_task = ended.what.kind == Background::Task;
            // Otherwise, its end would wake the agent.
            let is_it = note.work == Some(work) && is_task && note.delivery == Delivery::Note;
            is_it.then(|| ended.why.unwrap_or(Stopped::ByUser))
        })
    }

    /// `by` is the right that the run has. Whoever loses it ends what goes on with it.
    fn resume_run(
        &mut self,
        work: PromptId,
        name: &str,
        by: Option<GrantId>,
        brings_back: bool,
    ) -> Vec<News> {
        let failed = self.agent.agent().failed();
        let failed = failed.filter(|(_, failed)| *failed == Some(work));
        let is_broken_off = self.phase_of(work) == Phase::BrokenOff;
        let end = is_broken_off.then(|| self.end_of_run(work).ok().flatten());
        // Whoever has given some of its work to this agent has to see how it goes, and maybe has done it
        // themselves by now. But they don't know that somebody has raised the limit.
        let is_home = self.has_prompt(work);
        let problem = match end.flatten() {
            Some(News::Ended {
                how: End::Failed { why, message },
                ..
            }) if is_home || why == Why::Limit => message,
            // It's still at work or waits for something, or it has come to another end since then.
            _ => return self.how_is(work),
        };
        // Other agents may have used up the rest while it was waiting for the network.
        if let Some(limit) = self.limit_of(work) {
            let (why, message) = (Why::Limit, limit.message.to_string());
            return vec![News::Ended {
                how: End::Failed { why, message },
                said: String::new(),
                is_quiet: false,
            }];
        }
        let input = match failed {
            Some((turn, _)) => Input::Resume { turn },
            // Others have gone on here in the meantime. So it needs a turn of its own.
            None => {
                self.lift(work);
                Input::Prompt(prompts::goes_on(work, name, &problem))
            }
        };
        if self.is_archived() {
            // Whoever has archived it is done with it.
            match self.marks.run.is_some() {
                _ if brings_back => self.bring_back(),
                true => return vec![gone()],
                false => return vec![News::Gone(ARCHIVED.into())],
            }
        }
        self.by = by;
        let taken = self.pass_on(input);
        self.by = None;
        match taken {
            Ok(_) => self.how_is(work),
            Err(trouble) => vec![not_taken(trouble)],
        }
    }

    /// What whoever writes this prompt calls 9:00 is 9:00 in this time zone. And if an automation has made
    /// this session, it belongs to them now, unless it's another agent that works for the same run.
    pub fn note_zone(&mut self, action: &StateAction, zone: Option<&str>) {
        let message = match action {
            StateAction::ChatTurnStarted(new) => &new.message,
            StateAction::ChatPendingMessageSet(new) => &new.message,
            _ => return,
        };
        let is_own = prompts::work_of(message).is_some_and(|work| self.has_prompt(work));
        let zone = zone.map(str::to_owned).or(self.marks.zone.clone());
        let is_run = self.marks.run.is_some();
        let before = (self.marks.taken, self.marks.zone.take());
        self.marks.taken |= is_run && !is_own;
        self.marks.zone = zone;
        if before != (self.marks.taken, self.marks.zone.clone()) {
            self.marks_have_changed();
        }
    }

    /// A turn is about to start, and that's before anybody sees it. `extra` is from its prompt.
    pub fn turn_starts(&mut self, turn: PromptId, extra: &Value, work: Option<PromptId>) {
        self.work = work;
        let is_first = work == Some(turn);
        let is_run = work.is_some_and(|work| self.find_run(work).is_home);
        // If there's nothing to report in the end, it's as if it had never been there. That's about each
        // turn, because there may be a result between two of them that the user hasn't seen yet.
        let is_read = self.marks.read;
        self.marks.read_before_run = is_run.then_some(is_read);
        self.marks.unseen = (is_run && !is_read).then(|| self.unseen());
        // It has waited behind another turn, and the user was faster. Or there was nothing to report until
        // now, and another agent has found something.
        let comes_back = match is_first {
            true => prompts::brings_back(extra),
            false => self.is_only_for_run(),
        };
        if is_run {
            self.marks.archive_later = false;
            if comes_back && self.is_archived() {
                self.bring_back();
            } else if is_first && self.marks.brought_back {
                // Whatever comes of this one, there's something to see from before.
                self.marks.archived_before_run = false;
            }
        } else if !prompts::is_from_agent(extra) || !self.marks.archived_before_run {
            self.stay_in_list();
        }
        self.marks_have_changed();
        if let Some(work) = work {
            self.goes_on(work);
        }
    }

    fn goes_on(&mut self, work: PromptId) {
        let run = self.find_run(work);
        run.told = Some(Phase::Works);
        let is_home = run.is_home;
        if is_home && self.marks.run_result.take().is_some() {
            self.marks_have_changed();
        }
        let news = match is_home {
            true => self.news_of(work, Phase::Works),
            false => vec![News::Leaves(true)],
        };
        news.into_iter().for_each(|news| self.tell(work, news));
    }

    /// With which right somebody has started or resumed the running turn.
    fn right_of_turn(&self) -> Option<GrantId> {
        let agent = self.agent.agent();
        let mut grants = agent.grants().into_iter();
        grants.find(|grant| agent.under_way(*grant).turn.is_some())
    }

    /// With which right this call of its agent does something. It can go on in the background, next to
    /// something that another device has set going.
    pub fn right_of_agent(&self, call: Option<ExecutionId>) -> Option<GrantId> {
        let agent = self.agent.agent();
        let mut background = agent.background().iter();
        match background.find(|it| Some(it.call) == call) {
            Some(left) => left.right_of_turn(),
            None if agent.turn().is_some() => self.right_of_turn(),
            // A program that doesn't say where it comes from.
            None => agent.background().first()?.right_of_turn(),
        }
    }

    /// What's in here for the user before the next turn starts.
    fn unseen(&self) -> Unseen {
        let last = self.chat.turns.last();
        let status = match last.map(|turn| &turn.state) {
            Some(TurnState::Error) => Status::Failed,
            _ => Status::Idle,
        };
        let mut summary = self.update_list();
        if !SessionStatus(self.summary.status).contains(SessionStatus::InProgress) {
            // That's when it was, and this step has come later.
            summary.modified_at.clone_from(&self.summary.modified_at);
        }
        summary.status = summary::status(status, false, self.is_archived());
        Unseen {
            need: notices::need(&summary, last, None, self.marks.unseen.as_ref()),
            is_outage: false,
        }
    }

    pub fn tell_automation(&mut self, event: &Event) {
        let Some(work) = self.work else { return };
        match event {
            Event::UsageChanged { turn, usage } => {
                let cost = Cost::of_turn(self.id, *turn, usage);
                self.tell(work, cost.clone().into_news(false));
                self.new_cost = Some((work, cost));
            }
            // Somebody has taken it up again after a failure.
            Event::TurnResumed { .. } => self.goes_on(work),
            _ => {}
        }
    }

    /// Whoever wants to know about the run with this prompt.
    pub fn tell(&self, work: PromptId, news: News) {
        if let Some(reporter) = self.host.automations.reporter(work, self.id) {
            reporter.send(news);
        }
    }

    /// Tells the runs what the last step means for them, and looks whether the session can go into the
    /// archive now.
    pub fn look_at_runs(&mut self) {
        let works = self.agent.agent().works();
        for work in &works {
            self.find_run(*work);
        }
        let mut runs = mem::take(&mut self.open_runs);
        runs.retain_mut(|run| {
            let phase = self.phase_of(run.work);
            if run.told.replace(phase) != Some(phase) {
                let news = match run.is_home {
                    true => self.news_of(run.work, phase),
                    false => vec![News::Leaves(phase.goes_on())],
                };
                self.note_result(&news);
                news.into_iter().for_each(|news| self.tell(run.work, news));
            }
            works.contains(&run.work)
        });
        self.open_runs = runs;

        let agent = self.agent.agent();
        if self.marks.archive_later && agent.background().is_empty() && agent.is_done() {
            self.put_away();
        }
    }

    /// The user can stop waiting for it now. Each host says this once more when it starts, but they only
    /// have to hear it once, and any other failure they know already.
    fn give_up(&mut self, work: PromptId) {
        let is_hidden = self.failed_run() == Some(work) && self.agent.agent().has_outage();
        if is_hidden && self.marks.read_before_run.take().is_some() {
            self.marks.unseen = None;
            self.show_it();
            self.marks_have_changed();
            if self.marks.read {
                self.set_run_read(false);
            }
        }
    }

    fn set_run_read(&mut self, is_read: bool) {
        self.set_read(is_read);
        let action = ChatIsReadChangedAction { is_read };
        self.tell_chat(StateAction::ChatIsReadChanged(action));
    }

    /// The last turn has ended. If it's from an automation, maybe nobody has to look at it.
    pub fn turn_has_ended(&mut self, end: &TurnEnd) {
        let Some(work) = self.work else { return };
        if !self.find_run(work).is_home {
            return;
        }
        let Some(shown) = self.chat.turns.last() else {
            return;
        };
        let (is_quiet, failure) = match ended_with(end, shown) {
            News::Ended { how, is_quiet, .. } => match how {
                End::Failed { why, .. } => (is_quiet, Some(why)),
                End::Completed | End::Cancelled => (is_quiet, None),
            },
            _ => (false, None),
        };
        // It goes on by itself, maybe a few times. So nobody has to do anything about it.
        let is_known = self.host.automations.reporter(work, self.id).is_some();
        let is_outage = failure == Some(Why::Outage) && is_known;
        let goes_on = is_outage || !self.phase_of(work).is_over();
        // After any other failure, somebody can let it go on, too.
        let is_over = !goes_on && failure.is_none();
        let was_read = match is_over {
            true => self.marks.read_before_run.take(),
            false => self.marks.read_before_run,
        };
        if !is_quiet && !goes_on {
            self.marks.unseen = None;
            match is_over {
                true => self.stay_in_list(),
                false => self.show_it(),
            }
            self.marks_have_changed();
            return;
        }
        if let Some(unseen) = self.marks.unseen.as_mut().filter(|_| is_outage) {
            unseen.is_outage = true;
            self.marks_have_changed();
        }
        let was_read = was_read == Some(true);
        if was_read {
            self.set_run_read(true);
        }
        // If there's still something to see from before, it stays.
        let was_archived = self.marks.archived_before_run;
        if !goes_on && (was_archived || was_read && self.is_only_for_run()) {
            self.put_away();
        }
    }
}

/// What each turn of this work has cost in this session.
pub fn costs_of(
    store: &Store,
    session: SessionId,
    work: PromptId,
) -> Result<Vec<Cost>, StoreError> {
    let turns = turns_of(&store.read(session)?, work)?.into_iter();
    let costs = turns.map(|head| Cost::of_turn(session, head.id, &head.usage));
    Ok(costs.collect())
}

/// The turns of the run with this prompt in the order in which they were there.
fn turns_of(reader: &Reader, work: PromptId) -> Result<Vec<TurnHead>, StoreError> {
    let (mut before, mut turns) = (None, Vec::new());
    loop {
        let page = reader.heads(before, PAGE)?;
        let Some(oldest) = page.first() else { break };
        before = Some(oldest.id);
        let mut page = page.into_iter().rev();
        let is_whole = page.any(|head| {
            let is_first = head.id == work;
            if is_first || head.work == Some(work) {
                turns.push(head);
            }
            is_first
        });
        if is_whole {
            break;
        }
    }
    turns.reverse();
    Ok(turns)
}

fn gone() -> News {
    News::Ended {
        how: End::Cancelled,
        said: String::new(),
        is_quiet: false,
    }
}

/// `None` after an outage. Mostly, the run goes on by itself then, and only the automation knows whether it does.
fn result_of(how: &End, said: &str) -> Option<RunResult> {
    let (how, said) = match how {
        End::Completed => (RunEnd::Completed, said.to_owned()),
        End::Cancelled => (RunEnd::Cancelled, String::new()),
        End::Failed { why, message } => match why {
            Why::Outage => return None,
            Why::Limit => (RunEnd::AtLimit, String::new()),
            Why::Other => (RunEnd::Failed, first_line(message)),
        },
    };
    Some(RunResult { how, said })
}

fn ended_with(end: &TurnEnd, turn: &Turn) -> News {
    let mut parts = turn.response_parts.iter().rev();
    let said = parts.find_map(|part| match part {
        ResponsePart::Markdown(text) if !text.content.trim().is_empty() => Some(&text.content),
        _ => None,
    });
    let said = said.map(String::as_str).unwrap_or_default();
    let Some(how) = end_of(end) else {
        return News::TakenBack;
    };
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

#[cfg(test)]
mod tests {
    use sepulkit_core::message::Author;

    use super::{
        super::{
            summary::Marks,
            testing::{Testing, prompt},
        },
        *,
    };

    /// What only runs once is gone when it's over. After that, only its session knows what has come of it.
    #[test]
    fn a_session_keeps_the_result_of_the_run_that_it_was_made_for() {
        let mut testing = Testing::new();
        testing.open.marks.run = Some(RunOf {
            automation: "once".into(),
            id: Uuid::new_v4(),
        });
        let first = prompt(Author::Sepulkit, Delivery::Queue);
        let work = Some(first.id);
        testing.turn_of(Prompt { work, ..first });
        assert!(testing.open.save_marks(Care::Quick));
        let Open { host, id, .. } = &testing.open;
        let saved = host.store.read(*id).unwrap().info().unwrap();
        let expected = RunResult {
            how: RunEnd::Completed,
            said: "Nothing.".into(),
        };
        assert_eq!(Marks::of(&saved).result_of_run(), Some(expected.clone()));

        // Something has ended that it had left in the background, so its agent goes on.
        let next = prompt(Author::Sepulkit, Delivery::Queue);
        let next = testing.open.pass_on(Input::Prompt(Prompt { work, ..next }));
        assert!(next.is_ok());
        assert_eq!(testing.open.marks.result_of_run(), None, "it isn't over");
        testing.finish();
        assert_eq!(testing.open.marks.result_of_run(), Some(expected));
    }
}
