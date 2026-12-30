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
    agent::{Event, Input, ModelChoice, Prompt, Status, TurnEnd, TurnHead},
    id::{GrantId, PromptId},
    message::{Author, Usage, UserMessage},
};
use sepulkit_link::{
    automations::{Waits, is_nothing},
    extension::Chain,
};
use sepulkit_store::{Reader, StoreError};
use serde_json::Value;
use uuid::Uuid;

use super::{
    Actor, Create,
    carry_out::Trouble,
    open::Open,
    summary::{self, RunOf, Unseen},
};
use crate::{
    automations::{ARCHIVED, DELETED, End, News, Reporter, Why, end_of, first_line},
    notices, prompts,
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
        /// See [`prompts::brings_back`].
        brings_back: bool,
    },
    /// It has used up what it may cost, and this says so. Its turn ends after its step, and none that
    /// something in the background would start later gets to the model.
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
    /// See [`Marks::chain`](super::summary::Marks::chain).
    pub chain: Option<Chain>,
    /// The session of the agent that has set up the automation, if it was one.
    pub set_up_in: Option<Uri>,
}

/// The last run in a session, as long as nobody has written anything else there.
///
/// Its first turn is from the automation. Others can follow, because something has ended that one of its
/// turns had left [in the background], and only after all of them, the run is over. In between, there can
/// be turns that go on with the work of somebody else. Those have nothing to do with it. But if somebody
/// writes something new, they take over, and whatever comes after that is theirs.
///
/// [in the background]: super::background
pub struct OpenRun {
    /// The prompt of the run, and its first turn.
    prompt: PromptId,
    turns: Vec<PromptId>,
    /// What its last turn has cost until now, and all before that one together.
    cost: u64,
    before: u64,
    phase: Phase,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Works,
    /// Its last turn has ended, but its agent waits for something in the background.
    Waits,
    Over {
        /// Whether it `leaves` something there that does nothing. Its agent doesn't wait for that any
        /// more, but if it ends one day, the run goes on.
        leaves: bool,
    },
}

impl OpenRun {
    fn new(prompt: PromptId) -> Self {
        Self {
            prompt,
            turns: vec![prompt],
            cost: 0,
            before: 0,
            phase: Phase::Works,
        }
    }

    /// Whether one of these turns belongs to it.
    fn has_any(&self, turns: impl IntoIterator<Item = PromptId>) -> bool {
        turns.into_iter().any(|turn| self.turns.contains(&turn))
    }

    /// The one that counts.
    fn last_turn(&self) -> PromptId {
        self.turns.last().copied().unwrap_or(self.prompt)
    }

    fn goes_on_in(&mut self, turn: PromptId) {
        self.turns.push(turn);
        self.before += mem::take(&mut self.cost);
        self.phase = Phase::Works;
    }
}

/// Whether a turn with this prompt has begun by itself, because something in the background had ended.
pub fn is_woken(prompt: &UserMessage) -> bool {
    prompt.author == Author::Sepulkit
}

fn nanos(usage: &Usage) -> u64 {
    usage.cost.map_or(0, |cost| cost.nanos)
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
            What::Start { prompt, new } => self.start_run(*prompt, new),
            what => match self.open_for_run() {
                Ok(open) => match what {
                    What::Start { .. } | What::HowIsIt => open.how_is(prompt),
                    What::Resume { brings_back } => open.resume_run(prompt, by, brings_back),
                    What::Halt(message) => {
                        let run = open.open_run.as_ref();
                        if let Some(run) = run.filter(|run| run.prompt == prompt) {
                            let turns = run.turns.clone();
                            open.report(Input::Halt { turns, message });
                        }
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

    fn start_run(&mut self, prompt: Prompt, new: Option<Box<NewSession>>) -> Vec<News> {
        let by = self.by;
        let run = new.as_ref().map(|new| RunOf {
            automation: new.automation.clone(),
            id: new.run,
        });
        let zone = new.as_ref().map(|new| new.zone.clone());
        let chain = new.as_ref().and_then(|new| new.chain);
        let set_up_in = new.as_ref().and_then(|new| new.set_up_in.as_deref());
        let allow_all = self.host.allowed_like_in(set_up_in, by);
        if let Some(new) = new {
            let created = self.create(Create {
                title: new.title,
                model: new.model,
                run: run.clone(),
                zone: Some(new.zone),
                chain,
                allow_all,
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
        if is_archived && !prompts::brings_back(&prompt.extra) {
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
            Some(run) if !open.marks.taken => {
                open.marks.run = Some(run);
                open.marks.zone = open.marks.zone.take().or(zone);
                open.marks.chain = open.marks.chain.or(chain);
                open.marks.allow_all = open.marks.allow_all.or(allow_all);
                open.look_at_allow_all();
            }
            Some(_) => {}
            None => open.note_taken(),
        }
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
        agent.is_done() && !waiting.all(|prompt| prompt.delivery.is_note())
    }

    /// The last turn has failed because of an outage, and the run that it belongs to goes on by itself.
    /// Another prompt would put an end to that.
    fn waits_for_run(&self) -> bool {
        let last = self.chat.turns.last();
        let has_failed = last.is_some_and(|turn| turn.state == TurnState::Error)
            && self.agent.agent().turn().is_none();
        let run = self.open_run.as_ref().filter(|_| has_failed);
        run.is_some_and(|run| self.host.automations.is_under_way(run.prompt))
    }

    /// Whether its agent waits for something that this run has left in the background.
    fn goes_on_later(&self, run: &OpenRun) -> bool {
        let waits_for = self.agent.agent().waits_for();
        run.has_any(waits_for.filter_map(|it| it.turn))
    }

    /// Whether anything of it that's still there would wake the agent, see [`Phase::Over`].
    fn leaves(&self, run: &OpenRun) -> bool {
        let may_wake = self.agent.agent().may_wake();
        run.has_any(may_wake.filter_map(|it| it.turn))
    }

    /// Into the archive with this session. That would end what goes on in its background, so it waits
    /// for that.
    fn put_away(&mut self) {
        if self.agent.agent().background().is_empty() {
            return self.set_archived(true);
        }
        self.marks.archive_later = true;
        self.marks_have_changed();
    }

    /// For a session that was just opened.
    pub fn find_run(&self) -> Result<Option<OpenRun>, StoreError> {
        let running = self.chat.active_turn.as_ref().map(|turn| &turn.message);
        let last = running.or_else(|| Some(&self.chat.turns.last()?.message));
        let is_possible = last.is_some_and(|message| {
            use MessageKind::{Automation, SystemNotification};
            matches!(message.origin.kind, Automation | SystemNotification)
        });
        if !is_possible {
            return Ok(None);
        }
        let turns = turns_of(&self.host.store.read(self.id)?, None)?;
        let first = turns.first();
        let first = first.filter(|head| prompts::is_from_automation(&head.extra));
        let Some((first, (last, earlier))) = first.zip(turns.split_last()) else {
            return Ok(None);
        };
        let mut run = OpenRun {
            prompt: first.id,
            turns: turns.iter().map(|head| head.id).collect(),
            cost: nanos(&last.usage),
            before: earlier.iter().map(|head| nanos(&head.usage)).sum(),
            phase: Phase::Works,
        };
        if let Some(ended) = &last.ended {
            run.phase = self.phase_after(&run, &ended.end);
        }
        Ok(Some(run))
    }

    /// Where a run is whose last turn has ended like this.
    fn phase_after(&self, run: &OpenRun, end: &TurnEnd) -> Phase {
        match *end == TurnEnd::Completed && self.goes_on_later(run) {
            true => Phase::Waits,
            false => Phase::Over {
                leaves: self.leaves(run),
            },
        }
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
        if self
            .agent
            .agent()
            .waiting()
            .iter()
            .any(|it| it.id == prompt)
        {
            let waits = match self.waits_for_user() {
                true => Waits::User,
                false => Waits::Turn,
            };
            return vec![News::Given(Some(waits))];
        }
        let run = self.open_run.as_ref().filter(|run| run.prompt == prompt);
        let leaves = match run.map(|run| (run.phase, run.before + run.cost)) {
            Some((Phase::Works, cost)) => return vec![News::Cost(cost), News::Given(None)],
            Some((Phase::Waits, cost)) => {
                return vec![News::Cost(cost), News::Given(Some(Waits::Command))];
            }
            Some((Phase::Over { leaves }, _)) => leaves,
            None => false,
        };
        self.how_it_ended(prompt, leaves)
    }

    fn how_it_ended(&self, prompt: PromptId, leaves: bool) -> Vec<News> {
        self.read_end(prompt, leaves).unwrap_or_else(|error| {
            tracing::warn!(session = %self.id, %error, "couldn't find out how a run is");
            vec![News::Trouble(error.to_string())]
        })
    }

    fn read_end(&self, prompt: PromptId, leaves: bool) -> Result<Vec<News>, StoreError> {
        let reader = self.host.store.read(self.id)?;
        // If it isn't there, nobody has to look through the whole session for it.
        let Some(mut turn) = reader.turn(prompt)? else {
            return Ok(vec![gone()]);
        };
        let turns = turns_of(&reader, Some(prompt))?;
        if let Some(last) = turns.last().filter(|last| last.id != prompt)
            && let Some(last) = reader.turn(last.id)?
        {
            turn = last;
        }
        let cost = turns.iter().map(|head| nanos(&head.usage)).sum();
        let mut news = vec![News::Cost(cost), News::Leaves(leaves)];
        if let Some(ended) = &turn.head.ended {
            let shown = show::turn(self.id.into(), &turn);
            news.push(ended_with(&ended.end, &shown));
        }
        Ok(news)
    }

    /// `by` is the right that the run has. Whoever loses it ends what goes on with it.
    fn resume_run(
        &mut self,
        prompt: PromptId,
        by: Option<GrantId>,
        brings_back: bool,
    ) -> Vec<News> {
        let run = self.open_run.as_ref().filter(|run| run.prompt == prompt);
        let mut waiting = self.agent.agent().waiting().iter();
        let turn = match run {
            Some(run) if matches!(run.phase, Phase::Over { .. }) => run.last_turn(),
            Some(_) => return self.how_is(prompt),
            // It hasn't even begun.
            None if waiting.any(|it| it.id == prompt) => return self.how_is(prompt),
            // The user has gone on in another way.
            None => return vec![gone()],
        };
        if self.is_archived() {
            // Whoever has archived it is done with it.
            match self.marks.run.is_some() {
                _ if brings_back => self.set_archived(false),
                true => return vec![gone()],
                false => return vec![News::Gone(ARCHIVED.into())],
            }
        }
        self.by = by;
        let taken = self.pass_on(Input::Resume { turn });
        self.by = None;
        match taken {
            Ok(_) => vec![News::Given(None)],
            Err(Trouble::Refused(fault)) if fault.code != rpc::INTERNAL_ERROR => {
                let news = self.how_is(prompt);
                let has_failed = |news: &News| {
                    let how = match news {
                        News::Ended { how, .. } => how,
                        _ => return false,
                    };
                    matches!(how, End::Failed { .. })
                };
                match news.iter().any(has_failed) {
                    // Nobody can go on with it any more.
                    true => vec![gone()],
                    // The user has done that already, and by now, it has come to its end.
                    false => news,
                }
            }
            Err(trouble) => vec![not_taken(trouble)],
        }
    }

    /// What whoever writes this prompt calls 9:00 is 9:00 in this time zone. And if an automation has made
    /// this session, it belongs to them now.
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
        let before = (self.marks.taken, self.marks.zone.take());
        self.marks.taken |= is_run;
        self.marks.zone = zone;
        if before != (self.marks.taken, self.marks.zone.clone()) {
            self.marks_have_changed();
        }
    }

    /// A turn is about to start, and that's before anybody sees it. `after` are the turns whose work it
    /// goes on with, see [`Event::TurnStarted`].
    pub fn turn_starts(
        &mut self,
        turn: PromptId,
        prompt: &UserMessage,
        extra: &Value,
        after: &[PromptId],
    ) {
        // If there's nothing to report in the end, it's as if it had never been there.
        let is_read = self.marks.read;
        self.marks.archive_later = false;
        self.marks_have_changed();
        if let Some(run) = &mut self.open_run
            && run.has_any(after.iter().copied())
        {
            self.marks.read_before_run = Some(is_read);
            return run.goes_on_in(turn);
        }
        if is_woken(prompt) {
            // The run is where it was. But now there's something else in here that the user should see.
            self.marks.archived_before_run = false;
            self.marks.unseen = None;
            return;
        }
        if let Some(run) = &self.open_run {
            let prompt = run.prompt;
            match run.phase {
                Phase::Waits => self.end_run(self.how_it_ended(prompt, false)),
                Phase::Over { leaves: true } => self.tell(prompt, News::Leaves(false)),
                Phase::Works | Phase::Over { leaves: false } => {}
            }
        }
        let is_run = prompts::is_from_automation(extra);
        self.open_run = is_run.then(|| OpenRun::new(turn));
        self.marks.read_before_run = is_run.then_some(is_read);
        let unseen = (is_run && !is_read).then(|| self.unseen());
        self.marks.unseen = unseen;
        if is_run && prompts::brings_back(extra) && self.is_archived() {
            // It has waited behind another turn, and the user was faster.
            self.marks.archived_before_run = true;
            self.set_archived(false);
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
        }
    }

    pub fn tell_automation(&mut self, event: &Event) {
        let (Event::TurnStarted { turn, .. }
        | Event::TurnResumed { turn }
        | Event::UsageChanged { turn, .. }) = event
        else {
            if let Event::PromptRemoved { id, .. } = event {
                // The user has taken it back.
                self.tell(*id, gone());
            }
            return;
        };
        let run = self.open_run.as_mut();
        let Some(run) = run.filter(|run| run.last_turn() == *turn) else {
            return;
        };
        let news = match event {
            Event::UsageChanged { usage, .. } => {
                run.cost = nanos(usage);
                News::Cost(run.before + run.cost)
            }
            // Maybe it has waited, or somebody has taken it up again after a failure.
            _ => {
                run.phase = Phase::Works;
                News::Given(None)
            }
        };
        let prompt = run.prompt;
        self.tell(prompt, news);
    }

    /// Whoever wants to know about the run with this prompt.
    fn tell(&self, prompt: PromptId, news: News) {
        if let Some(reporter) = self.host.automations.reporter(prompt) {
            reporter.send(news);
        }
    }

    /// The run is over, although no turn of it has just ended.
    fn end_run(&mut self, news: Vec<News>) {
        if let Some(run) = &mut self.open_run {
            run.phase = Phase::Over { leaves: false };
            let prompt = run.prompt;
            self.marks.read_before_run = None;
            self.marks.archived_before_run = false;
            self.marks.unseen = None;
            self.marks_have_changed();
            news.into_iter().for_each(|news| self.tell(prompt, news));
        }
    }

    /// Looks what the last step means for the run, and whether the session can go into the archive now.
    pub fn look_at_run(&mut self) {
        if let Some(run) = &self.open_run {
            let prompt = run.prompt;
            let leaves = self.leaves(run);
            match run.phase {
                Phase::Waits if !self.goes_on_later(run) => {
                    let is_working = self.agent.agent().turn().is_some();
                    self.end_run(match is_working {
                        // This turn is about something else, but it has taken along what the run was
                        // waiting for.
                        true => self.how_it_ended(prompt, false),
                        // Somebody has stopped that, so nothing wakes the agent any more.
                        false => vec![gone()],
                    });
                }
                Phase::Over { leaves: before } if leaves != before => {
                    if let Some(run) = &mut self.open_run {
                        run.phase = Phase::Over { leaves };
                    }
                    self.tell(prompt, News::Leaves(leaves));
                }
                _ => {}
            }
        }
        let agent = self.agent.agent();
        if self.marks.archive_later && agent.background().is_empty() && agent.is_done() {
            self.marks.archive_later = false;
            self.set_archived(true);
        }
    }

    /// The user can stop waiting for it now. Each host says this once more when it starts, but they only
    /// have to hear it once.
    fn give_up(&mut self, prompt: PromptId) {
        if self.marks.read_before_run.take().is_none() {
            return;
        }
        self.marks_have_changed();
        let run = self.open_run.as_ref();
        let is_last = run.is_some_and(|run| run.prompt == prompt);
        if is_last && self.agent.agent().turn().is_none() && self.marks.read {
            self.set_run_read(false);
        }
    }

    fn set_run_read(&mut self, is_read: bool) {
        self.set_read(is_read);
        let action = ChatIsReadChangedAction { is_read };
        self.tell_chat(StateAction::ChatIsReadChanged(action));
    }

    /// The last turn has ended. If it's from an automation, that one wants to know, and maybe nobody else
    /// does. If something had ended in the background just before that, the next one has started by itself
    /// in the same step, and goes on with the work of `next`.
    pub fn turn_has_ended(&mut self, turn: PromptId, end: &TurnEnd, next: &[PromptId]) {
        let run = self.open_run.as_ref();
        let Some(run) = run.filter(|run| run.last_turn() == turn) else {
            return;
        };
        let Some(shown) = self.chat.turns.last() else {
            return;
        };
        let prompt = run.prompt;
        let phase = match run.has_any(next.iter().copied()) {
            true => Phase::Waits,
            false => self.phase_after(run, end),
        };
        let waits = phase == Phase::Waits;
        let news = match waits {
            true => News::Given(Some(Waits::Command)),
            false => ended_with(end, shown),
        };
        let is_quiet = matches!(news, News::Ended { is_quiet: true, .. });
        let failure = match &news {
            News::Ended {
                how: End::Failed { why, .. },
                ..
            } => Some(*why),
            _ => None,
        };
        let reporter = self.host.automations.reporter(prompt);
        // It goes on by itself, maybe a few times. So nobody has to do anything about it.
        let goes_on = waits || failure == Some(Why::Outage) && reporter.is_some();
        if let Some(reporter) = reporter {
            if let Phase::Over { leaves } = phase {
                reporter.send(News::Leaves(leaves));
            }
            reporter.send(news);
        }
        if let Some(run) = &mut self.open_run {
            run.phase = phase;
        }
        // After any other failure, somebody can let it go on, too.
        let (was_read, was_archived) = match goes_on || failure.is_some() {
            true => (self.marks.read_before_run, false),
            false => (
                self.marks.read_before_run.take(),
                mem::take(&mut self.marks.archived_before_run),
            ),
        };
        if !is_quiet && !goes_on {
            self.marks.unseen = None;
        } else if was_read == Some(true) {
            self.set_run_read(true);
        }
        if is_quiet && (was_archived || self.is_only_for_run()) {
            self.put_away();
        }
    }
}

/// The turns of the run with this prompt, or of the last thing in this session that somebody has wanted.
/// None if there's no such turn.
fn turns_of(reader: &Reader, prompt: Option<PromptId>) -> Result<Vec<TurnHead>, StoreError> {
    let (mut before, mut woken) = (None, Vec::<TurnHead>::new());
    loop {
        let page = reader.heads(before, PAGE)?;
        let Some(oldest) = page.first() else {
            return Ok(Vec::new());
        };
        before = Some(oldest.id);
        for head in page.into_iter().rev() {
            let is_wanted = !is_woken(&head.message);
            if prompt.map_or(is_wanted, |prompt| head.id == prompt) {
                let mut turns = vec![head];
                for head in woken.into_iter().rev() {
                    let of = |turn: &TurnHead| head.after.contains(&turn.id);
                    if turns.iter().any(of) {
                        turns.push(head);
                    }
                }
                return Ok(turns);
            }
            match is_wanted {
                // Whatever comes after this is theirs.
                true => woken.clear(),
                false => woken.push(head),
            }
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
