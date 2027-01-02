//! An open session: its agent, and what clients see of it.
//!
//! Clients keep copies of `chat` and `state`. Those only change through actions that everyone
//! gets, so that all copies stay the same.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use ahp::reducers::{ReduceOutcome, apply_action_to_chat, apply_action_to_session};
use ahp_types::{
    actions::{
        ActionOrigin, ChatActivityChangedAction, ChatIsReadChangedAction,
        ChatToolCallContentChangedAction, ChatTruncatedAction, ChatTurnsLoadedAction,
        PartialChatSummary, SessionActivityChangedAction, SessionChatAddedAction,
        SessionChatRemovedAction, SessionChatUpdatedAction, SessionCustomizationsChangedAction,
        SessionInputNeededRemovedAction, SessionInputNeededSetAction,
        SessionIsArchivedChangedAction, SessionIsReadChangedAction, SessionMetaChangedAction,
        SessionTitleChangedAction, SessionWorkingDirectoryReplacedAction,
        SessionWorkingDirectorySetAction, StateAction,
    },
    common::{ROOT_RESOURCE_URI, StringOrMarkdown, Uri},
    notifications::SessionSummaryChangedParams,
    state::{
        ChatState, Customization, PendingMessageKind, ResponsePart, SessionInputRequest,
        SessionState, SessionStatus, SessionSummary, SessionToolConfirmationRequest,
        ToolCallConfirmationState, ToolCallState, ToolResultContent, ToolResultTextContent,
        TurnState,
    },
};
use sepulkit_core::{
    agent::{
        Action, Event, FailureKind, Input, ModelChoice, NoteReason, Output, Prompt, Refusal, Taken,
        TurnEnd, Work,
    },
    id::{ExecutionId, GrantId, PromptId, RequestId, SessionId},
    message::{self, Usage, UserMessage},
    model::ReplyEvent,
    time::Timestamp,
    tool::{FindInstructions, Workplace},
};
use sepulkit_extensions::{self as extensions, News};
use sepulkit_import::Source;
use sepulkit_link::{
    attention::Need,
    devices::TakenBackIn,
    extension::{self, AddFile, AddedFile, Context, Cost, SessionExtra, UseOfKeeping},
    files,
};
use sepulkit_store::{Care, Session, StoreError};
use sepulkit_tools::{INTERNET, had_internet, knows_lock};
use serde_json::Value;

use super::{
    Answer, Job,
    background::{self, Watch},
    carry_out::{Accepted, Part, Trouble},
    changes::Changes,
    coming::View,
    kept,
    run::OpenRun,
    summary::{self, CHAT_TITLE, Marks, chat_summary},
    together,
    work::{self, Asking, Running, Seen},
};
use crate::{
    automations, branches, customizations,
    handover::{Business, RunningCall},
    history,
    host::Host,
    hub::ConnectionId,
    models, names, notices, prompts,
    rpc::Fault,
    sessions::Inbox,
    settings::Memory,
    show::{self, Show},
};

/// How often clients get new output of a running command.
const OUTPUT_PAUSE: Duration = Duration::from_millis(100);

/// The pause before trying again to save what couldn't be saved. It doubles each time.
const FIRST_SAVE_PAUSE: Duration = Duration::from_millis(100);
const LONGEST_SAVE_PAUSE: Duration = Duration::from_secs(5);
/// When to [wait for the disk](Open::settle). By then, all clients have done what they do by themselves after they've
/// heard of something. And if a turn has just started, no model has answered yet.
const SETTLE_AFTER: Duration = Duration::from_millis(200);

/// Clients only learn that something can't be saved if it takes longer than this.
const SHORT_TROUBLE: Duration = Duration::from_secs(1);

/// How long a client waits for something that can't be saved.
const LONGEST_WAIT: Duration = Duration::from_secs(10);

/// Clients learn that the agent waits for extensions if it takes longer than this.
const SHORT_ADVICE: Duration = Duration::from_secs(1);

/// Saving a step normally takes some milliseconds.
const SLOW_STEP: Duration = Duration::from_millis(500);

/// In characters.
const LONGEST_AUTOMATIC_TITLE: usize = 60;

pub struct Open {
    pub host: Arc<Host>,
    pub id: SessionId,
    pub session_uri: Uri,
    pub chat_uri: Uri,
    pub agent: Session,
    /// As clients have it, except that only the newest turn is here. All others are on the disk.
    pub chat: ChatState,
    /// As clients have it.
    pub state: SessionState,
    /// As it is in lists.
    pub summary: SessionSummary,
    /// What it needs the user for, as the host knows it. `None` if it hasn't said that yet.
    need: Option<Option<Need>>,
    pub marks: Marks,
    /// When to save the marks. `None` if they haven't changed.
    pub marks_due: Option<Instant>,
    /// When to [wait for the disk](Self::settle).
    settle_at: Option<Instant>,
    /// If another program has recorded it.
    source: Option<Source>,
    /// Why the last import didn't bring what's new.
    pub import_problem: Option<String>,
    /// The action of a client that is being carried out. What follows from it says so.
    pub echo: Option<Asked>,
    /// The same for a wish to stop, which takes longer.
    pub stopping: Option<Asked>,
    /// With which right that client does this, if it's on another device.
    pub by: Option<GrantId>,
    /// What clients want and the agent has taken, although it isn't saved yet.
    late: Vec<Late>,
    unsaved: Option<Unsaved>,
    /// The connections of `state.active_clients`.
    pub clients: HashMap<String, ConnectionId>,
    /// The folder without links, for asking whether it's trusted.
    folder: PathBuf,
    pub is_folder_missing: bool,
    /// An import can name any folder, also one on another computer. Windows would sign in there as soon
    /// as anyone looks, so nobody does before somebody wants to work there.
    is_far: bool,
    /// Somebody should look at the instructions and skills again when there's time.
    pub has_old_instructions: bool,
    /// The model with which the newest turn has started.
    model: String,
    /// How full the context is, and what the session has cost.
    gauges: Gauges,
    /// The questions to the model and to extensions.
    asks: HashMap<RequestId, Asking>,
    consulting: Option<Consulting>,
    /// The number of the sign-in that was used last.
    sign_in: u64,
    runs: HashMap<ExecutionId, Running>,
    /// Calls that may run without a question, but only because the user trusts the folder.
    trusted_calls: HashSet<ExecutionId>,
    /// With which right the user has allowed everything here, as the agent knows it. The outer `None`
    /// means that they're asked.
    pub allowed: Option<Option<GrantId>>,
    scratch: Option<PathBuf>,
    wake: Option<Wake>,
    /// Over what goes on in the background.
    pub watch: Watch,
    /// The runs of automations that something in here is for.
    pub open_runs: Vec<OpenRun>,
    /// Which one of them the last turn is for.
    pub work: Option<PromptId>,
    /// Those that have reached their limit.
    pub halts: BTreeMap<PromptId, automations::Reached>,
    /// What the last reply has cost, all in all, if that was for a run.
    pub new_cost: Option<(PromptId, automations::Cost)>,
    pub changes: Changes,
    pub reports: Inbox,
}

/// An action, and the client that has sent it.
pub type Asked = (StateAction, ActionOrigin);

/// It takes a moment to find out, so it's only done when it could be different.
#[derive(Default)]
struct Gauges {
    context: Option<Context>,
    cost: Option<Cost>,
    cost_of_keeping: Option<Cost>,
    use_of_keeping: Option<UseOfKeeping>,
    /// The same as `cost`, also if that's nothing. `None` as long as nobody could find out.
    so_far: Option<message::Cost>,
    is_old: bool,
}

/// The agent waits for the disk, and everyone else waits for the agent.
struct Unsaved {
    problem: String,
    since: Instant,
    /// When to try again.
    next: Instant,
    pause: Duration,
    /// Whether clients know. Then this is the activity that they saw before.
    shown_instead_of: Option<Option<String>>,
}

struct Late {
    asked: Option<Asked>,
    /// `None` if the client has waited for too long.
    answer: Option<Answer>,
    until: Instant,
}

/// The agent waits for what extensions have to say.
struct Consulting {
    since: Instant,
    /// Whether clients know.
    is_shown: bool,
}

struct Wake {
    at: Timestamp,
    /// When the agent asked for it.
    since: Timestamp,
}

fn real_or_same(folder: &Path) -> PathBuf {
    files::real_path(folder).unwrap_or_else(|_| folder.into())
}

impl Open {
    /// Shows a session that was just created or opened. Its agent is on hold and has a blank setup.
    pub fn new(host: Arc<Host>, agent: Session, reports: Inbox) -> Result<Self, StoreError> {
        let info = agent.info();
        let id = info.id;
        let mut marks = Marks::of(info);
        let source = Source::of(info);
        // It's from an older version.
        let is_chat = host.chats.find(&info.folder).is_some();
        let has_no_project = marks.project.is_none() && source.is_none() && !is_chat;
        if has_no_project {
            let before = host.chats.of(info);
            host.chats.mark(&mut marks, &info.folder, before);
        }
        let name = summary::name(info, &marks);
        let running = agent.running_turn()?;
        let reader = host.store.read(id)?;
        let newest = match running {
            Some(_) => None,
            None => {
                let head = reader.heads(None, 1)?.pop();
                head.map(|head| reader.turn(head.id)).transpose()?.flatten()
            }
        };
        let branches = match source {
            Some(_) => reader.branches()?,
            None => Vec::new(),
        };
        drop(reader);
        let head = running.as_ref().or(newest.as_ref()).map(|turn| &turn.head);
        let model = head.map(|head| head.model.clone()).unwrap_or_default();
        let changed = head.map_or(info.created, |head| {
            let took = head.ended.as_ref().map(|ended| ended.took);
            head.started + took.unwrap_or_default()
        });
        let waiting = agent.agent().waiting().iter();
        let waiting: Vec<_> = waiting.filter_map(prompts::show_waiting).collect();
        let steering = waiting.iter().rev();
        let mut steering = steering.filter(|it| it.kind == Some(PendingMessageKind::Steering));

        let status = agent.agent().status();
        let status = summary::status(status, marks.chat_read, marks.chat_archived);
        let chat_uri = names::chat_uri(&name);
        let chat = ChatState {
            turns: newest
                .iter()
                .map(|turn| show::turn(id.into(), turn))
                .collect(),
            active_turn: running
                .as_ref()
                .map(|turn| show::active_turn(id.into(), turn)),
            steering_message: steering.next().cloned(),
            queued_messages: Some(waiting).filter(|waiting| !waiting.is_empty()),
            background_work: Some(background::in_ahp(
                agent.agent(),
                &host.extensions.all.running(id),
            ))
            .filter(|it| !it.is_empty()),
            draft: marks.draft.clone(),
            ..summary::chat(chat_uri, CHAT_TITLE, status, names::time(changed))
        };
        let is_only_read = |source: &Source| !summary::has_gone_on(info, source);
        let has_folder = !info.folder.as_os_str().is_empty();
        let is_far = source.as_ref().is_some_and(is_only_read)
            && has_folder
            && sepulkit_paths::other_computer(&info.folder, &[]).is_some();
        let folder = match is_far {
            true => info.folder.clone(),
            false => real_or_same(&info.folder),
        };
        let add = |extra: &mut SessionExtra| host.show_rest(&marks, source.as_ref(), extra);
        let summary = summary::summary(&host.chats, info, &marks, source.as_ref(), None, add);
        let branches = branches.iter().map(|branch| branches::show(&name, branch));
        let chats = [chat_summary(&chat)].into_iter();
        let chats = chats.chain(branches.map(|branch| chat_summary(&branch)));
        let state = summary::state(&summary, chats.collect());
        let mut open = Self {
            id,
            session_uri: names::session_uri(&name),
            chat_uri: names::chat_uri(&name),
            chat,
            state,
            summary,
            need: None,
            marks,
            marks_due: has_no_project.then(Instant::now),
            settle_at: None,
            source,
            import_problem: None,
            echo: None,
            stopping: None,
            by: None,
            late: Vec::new(),
            unsaved: None,
            clients: HashMap::new(),
            folder,
            is_folder_missing: false,
            is_far,
            has_old_instructions: false,
            model,
            gauges: Gauges::default(),
            asks: HashMap::new(),
            consulting: None,
            sign_in: 0,
            runs: HashMap::new(),
            trusted_calls: HashSet::new(),
            allowed: None,
            scratch: None,
            wake: None,
            watch: Watch::default(),
            open_runs: Vec::new(),
            work: None,
            halts: BTreeMap::new(),
            new_cost: None,
            changes: Changes::new(&host, id, reports.clone()),
            reports,
            host,
            agent,
        };
        open.find_runs();
        open.state.customizations = Some(open.read_instructions());
        open.read_gauges();
        open.state.meta = open.meta();
        open.state.input_needed = Some(open.questions()).filter(|it| !it.is_empty());
        Ok(open)
    }

    pub fn channel(&self, part: Part) -> &str {
        match part {
            Part::Session => &self.session_uri,
            Part::Chat => &self.chat_uri,
        }
    }

    // The agent.

    /// Passes this to the agent and does what it wants. The events still have to be [shown](Self::show), so this is
    /// only for the functions below. All others take one of those.
    fn give(&mut self, input: Input) -> Result<(Result<Taken, Refusal>, Vec<Event>), Trouble> {
        self.let_through();
        let start = Instant::now();
        self.agent
            .consults(self.host.extensions.all.may_have_news());
        self.agent.keeps_cache(self.keeps_cache());
        let changes = &mut self.changes;
        let say = |turn, end: &TurnEnd| changes.at_end(turn, end);
        let output = self.agent.handle_and_say(self.by, now(), input, say);
        let took = start.elapsed();
        if took > SLOW_STEP {
            tracing::warn!(session = %self.id, ?took, "a step took long, maybe because of the disk");
        }
        self.start(output)
    }

    /// Whether the user may come back to this conversation soon.
    fn keeps_cache(&self) -> bool {
        let is_archived = self.is_archived() || self.marks.chat_archived;
        // The agent of a run may also have started it.
        let is_for_run =
            self.is_only_for_run() || self.work.is_some() && self.marks.started_by.is_some();
        self.host.choices.keeps_cache() && !is_archived && !is_for_run
    }

    /// The user has decided something that [this](Self::keeps_cache) depends on. With any input, the agent looks
    /// again what there's to do, and when.
    pub fn look_at_keeping(&mut self) {
        self.wake = None;
        self.report(Input::Wake);
    }

    /// The same for something that nobody waits for.
    pub fn report(&mut self, input: Input) {
        if let Some(input) = self.hold(input) {
            self.report_now(input);
        }
    }

    pub fn report_now(&mut self, mut input: Input) {
        self.lift_old_limits();
        let mut ended = None;
        // If the agent has given it up already, nobody waits for it any more.
        if let Input::ReplyFailed { request, error } = &mut input
            && self.asks.remove(request).is_some()
        {
            let handover = &self.host.handover;
            handover.request_failed(&self.host, self.id, error);
        }
        match &input {
            Input::Refreshed { request, .. } => {
                self.asks.remove(request);
                // Clients see what it has cost, and nothing else.
                self.gauges.is_old = true;
            }
            Input::Reply {
                request,
                event: ReplyEvent::Finished(_),
            } => {
                self.asks.remove(request);
                self.host.handover.has_answer(&self.host, self.id);
            }
            Input::Ran { call, .. } => drop(self.runs.remove(call)),
            Input::BackgroundEnded { call, .. } => ended = Some(*call),
            // The user has to approve it anyway.
            Input::Checked { call, check } if !matches!(check, Ok(it) if it.needs_approval.is_none()) =>
            {
                self.trusted_calls.remove(call);
            }
            _ => {}
        }
        // Clients don't hear any more what a turn costs that's over, so they only see it in the total. And this
        // is the work that it was for.
        let agent = self.agent.agent();
        let spent_later = match &input {
            Input::Spent { call, .. } => {
                let is_over = agent.turn().is_none() || agent.earlier_turn_of(*call).is_some();
                let left = agent.background().iter().find(|it| Some(it.call) == *call);
                is_over.then(|| left.and_then(|it| it.work))
            }
            Input::Refreshed { request, .. } => {
                let earlier = agent.earlier_turn_kept_by(*request);
                earlier.map(|(_, work)| work)
            }
            _ => None,
        };
        let given = self.give(input);
        if let Some(work) = spent_later {
            self.gauges.is_old = true;
            self.host.extensions.costs_grow(self.id);
            self.has_spent_later(work);
        }
        if let Some(call) = ended {
            // The agent has it now, also if it can't save it at the moment.
            self.host.ongoing.forget(call);
        }
        if let Ok((_, events)) = given {
            self.show(events);
        }
    }

    /// The same for what extensions have to say.
    pub fn take_advice(
        &mut self,
        request: RequestId,
        notes: Vec<(NoteReason, UserMessage)>,
        news: Option<News>,
    ) {
        self.asks.remove(&request);
        self.end_consulting();
        let Ok((answer, events)) = self.give(Input::Advised { request, notes }) else {
            return;
        };
        self.show(events);
        // Only what's saved counts. If this gets lost, the agent hears it once more.
        if let Some(news) = news.filter(|_| answer == Ok(Taken::Done)) {
            let (extensions, id) = (self.host.extensions.all.clone(), self.id);
            let told = async move { extensions.told(id, news).await };
            self.host.work.spawn(told);
        }
    }

    fn end_consulting(&mut self) {
        let consulting = self.consulting.take();
        if consulting.is_some_and(|it| it.is_shown) && self.chat.activity.is_some() {
            self.show_activity(None);
        }
    }

    /// The same for something that ends what's running. That doesn't wait for the disk.
    pub fn interrupt(&mut self, input: Input) {
        self.report(input);
        if self.unsaved.is_some() {
            self.stop_work();
        }
    }

    /// Ends everything that was set going with a right that's gone by now. Returns what that was.
    pub fn take_back(&mut self) -> Vec<(GrantId, TakenBackIn)> {
        let agent = self.agent.agent();
        let devices = &self.host.devices;
        let mut grants = agent.grants();
        grants.retain(|grant| devices.check(Some(*grant)).is_err());
        if grants.is_empty() {
            return Vec::new();
        }
        let under_way: Vec<_> = grants.iter().map(|it| agent.under_way(*it)).collect();
        let stops = under_way.iter().any(|it| it.turn.is_some());
        // Its agent may just have built another version of Sepulkit. With that, whoever wanted it would
        // stay for good.
        let change = match stops {
            true => self.host.handover.take_back_from(&self.host, self.id),
            false => None,
        };
        let count = |list: usize| u32::try_from(list).unwrap_or(u32::MAX);
        let lost = grants.iter().zip(&under_way).map(|(grant, it)| {
            let lost = TakenBackIn {
                session: self.session_uri.clone(),
                title: self.summary.title.clone(),
                turn: it.turn.is_some(),
                prompts: count(it.prompts.len()),
                approvals: count(it.calls.len()),
                background: count(it.background.len()),
                change: it.turn.and(change.clone()),
            };
            (*grant, lost)
        });
        let lost: Vec<_> = lost.collect();
        tracing::info!(session = %self.id, ?under_way, "a device may not do this any more");
        // Otherwise, a run that has only been waiting would just be over.
        let prompts = under_way.iter().flat_map(|it| &it.prompts);
        prompts.for_each(|prompt| self.tell(*prompt, automations::News::TakenBack));
        let input = Input::TakeBack(grants);
        match stops {
            true => self.interrupt(input),
            false => self.report(input),
        }
        if self.unsaved.is_some() {
            // This doesn't wait for the disk either.
            let calls = under_way.iter().flat_map(|it| &it.calls);
            let runs = calls.filter_map(|call| self.runs.get(call));
            runs.for_each(|run| run.cancel.cancel());
            let background = under_way.iter().flat_map(|it| &it.background);
            background.for_each(|call| _ = self.host.ongoing.stop(*call));
        }
        lost
    }

    /// Also stops what the agent wanted to start before it can be saved.
    fn stop_work(&mut self) {
        self.asks.clear();
        self.end_consulting();
        self.reports.brake.pull(self.agent.agent().turn());
    }

    /// Passes on what a client wants, and shows what follows from it.
    pub fn pass_on(&mut self, input: Input) -> Result<Accepted, Trouble> {
        self.lift_old_limits();
        if !self.save_again() {
            // The agent's answer would get lost, so this has to be clear before.
            let running = self.agent.agent().turn();
            match input {
                Input::Stop { turn } if running == Some(turn) => {}
                Input::Stop { .. } => return Err(Refusal::NotRunning.into()),
                _ => return Err(self.refuse_for_now().into()),
            }
        }
        let begins_work = matches!(
            input,
            Input::Prompt(_) | Input::StartPrompt(_) | Input::Resume { .. }
        );
        if self.is_far && begins_work {
            self.is_far = false;
            self.folder = real_or_same(&self.folder);
            self.update_instructions();
            self.host.extensions.all.moved(&self.whereabouts());
        } else if self.may_start_stretch(&input) {
            self.update_instructions();
        }
        if begins_work && self.marks_due.is_some() {
            // If the host dies right after the prompt is saved, nobody comes here again. It wouldn't know, for
            // example, that the user has gone on here, and delete that together with an old run. They're on the disk
            // with the prompt, because that's in the same file.
            self.save_marks(Care::Quick);
        }
        let is_stop = matches!(input, Input::Stop { .. });
        let given = self.give(input);
        if is_stop && given.is_err() {
            self.stop_work();
        }
        let (answer, events) = given?;
        self.show(events);
        Ok(answer?.into())
    }

    fn start(
        &mut self,
        output: Result<Output, StoreError>,
    ) -> Result<(Result<Taken, Refusal>, Vec<Event>), Trouble> {
        let output = match output {
            Ok(output) => output,
            Err(error) => {
                self.note_trouble(&error);
                return Err(Trouble::NotSaved);
            }
        };
        self.end_trouble();
        self.changes.is_saved();
        self.act(output.actions);
        Ok((output.answer, output.events))
    }

    pub fn act(&mut self, actions: Vec<Action>) {
        for action in actions {
            self.start_work(action);
        }
    }

    fn start_work(&mut self, action: Action) {
        let reports = self.reports.clone();
        let cancel = reports.brake.token(self.agent.agent().turn());
        match action {
            Action::Ask { id, request } => {
                (self.host.warm_up)();
                self.sign_in = self.host.sign_in_number();
                let folder = self.agent.info().folder.clone();
                let asking = work::ask(&self.host, id, request, folder, cancel, reports);
                self.asks.insert(id, asking);
            }
            Action::Refresh { id, request, until } => {
                let left = until.since(now());
                let asking = work::refresh(&self.host, id, request, left, reports);
                self.asks.insert(id, asking);
            }
            // It may just have ended.
            Action::MakeWay { id, is_wanted } => {
                if let Some(asking) = self.asks.get(&id) {
                    asking.make_way(is_wanted);
                }
            }
            Action::Abort { id } => {
                self.asks.remove(&id);
                self.end_consulting();
            }
            Action::Consult { id, moment } => {
                let place = self.whereabouts();
                let asking = work::consult(&self.host, id, moment, place, cancel, reports);
                self.asks.insert(id, asking);
                self.consulting = Some(Consulting {
                    since: Instant::now(),
                    is_shown: false,
                });
            }
            Action::Check(work) => {
                let place = self.place(work.request, work.state.clone());
                if place.trusted {
                    self.trusted_calls.insert(work.call);
                }
                work::check(&self.host, work, place, cancel, reports);
            }
            Action::Run(work) => {
                let call = work.call;
                self.remember_yes(&work);
                let place = self.place(work.request, work.state.clone());
                let was_trusted = self.trusted_calls.remove(&call);
                let scratch = match self.scratch() {
                    // It was about to run when the user took the trust back.
                    Ok(_) if was_trusted && !place.trusted && self.allowed.is_none() => Err(
                        "It didn't run, because the user doesn't trust this folder any more. If \
                         you still need it, make the same call again, so that they can approve it."
                            .into(),
                    ),
                    Ok(scratch) => Ok(scratch),
                    Err(error) => Err(format!(
                        "Sepulkit couldn't create its scratch folder. {error}"
                    )),
                };
                match scratch {
                    Ok(scratch) => {
                        let title = &self.summary.title;
                        let seen = Seen {
                            watcher: self.changes.watcher.clone(),
                            call: self.changes.call(&work, title),
                        };
                        let (host, more) = (&self.host, self.instructions());
                        let run =
                            work::run(host, work, place, more, scratch, cancel, reports, seen);
                        self.runs.insert(call, run);
                    }
                    Err(problem) => {
                        let outcome = work::failed(problem);
                        reports.send(Job::Report(Input::Ran { call, outcome }));
                    }
                }
            }
            Action::Cancel { call } => {
                if let Some(run) = self.runs.get(&call) {
                    run.cancel.cancel();
                }
            }
            Action::Detach { call } => {
                if let Some(run) = self.runs.get(&call) {
                    run.detach.cancel();
                }
            }
            // Somebody has been waiting for its end since its call has returned.
            // If it has moved, the agent hears that next.
            Action::EndBackground { call } => _ = self.host.ongoing.stop(call),
            Action::Wake { at } => self.wake = at.map(|at| Wake { at, since: now() }),
        }
    }

    /// If the user has agreed that commands in this folder use the internet, later sessions don't have to ask again.
    fn remember_yes(&self, work: &Work) {
        let approved = work.approved.as_deref().unwrap_or_default();
        // Otherwise, nobody has read it.
        if approved.starts_with(INTERNET) && self.allowed.is_none() {
            let go_online = |memory: &mut Memory| memory.go_online(&self.folder, self.id, now());
            if let Err(error) = self.host.remembered.change(go_online) {
                tracing::warn!(session = %self.id, %error, "couldn't remember a yes for the internet");
            }
        }
    }

    /// If the conversation has begun without a lock, its agent doesn't know how to ask for more than it gets in one. So
    /// it goes on without.
    fn knows_lock(&self) -> bool {
        let known = self.agent.agent().known_tools();
        known.is_empty() || knows_lock(known)
    }

    /// `state` is the one of the tool.
    pub fn place(&self, request: RequestId, state: Option<Value>) -> Workplace {
        let shell = self.agent.agent().tool_state("shell");
        let (host, is_trusted) = (&self.host, self.is_trusted());
        // Otherwise, it may have read something private before, where nobody was asked.
        let is_from_here = !self.marks.moved && self.source.is_none();
        let begun_here = is_from_here.then(|| self.agent.info().created);
        let is_online = || host.remembered.is_online(&self.folder, self.id, begun_here);
        // If everything is allowed, only the session itself knows it.
        let had_internet = || shell.is_some_and(had_internet);
        let allows_all = self.allowed.is_some();
        let locks = !is_trusted && host.locks(&self.folder, allows_all) && self.knows_lock();
        let is_from_trusted = || {
            let repository = sepulkit_paths::repository(&self.folder)?;
            let common = files::real_path(&repository.common).ok()?;
            Some(repository.is_worktree && host.is_trusted(&common))
        };
        Workplace {
            session: self.id,
            request,
            folder: self.agent.info().folder.clone(),
            scratch: self.host.store.scratch_path(self.id),
            trusted: is_trusted,
            allows_all,
            locks,
            is_from_trusted: locks && is_from_trusted() == Some(true),
            internet: locks && (is_online() || allows_all && had_internet()),
            time_zone: self.marks.zone.clone(),
            work: self.agent.agent().work_of_turn().flatten(),
            trusted_folder: self.host.trusted_folder(&self.folder),
            state,
            shell_folder: shell.and_then(sepulkit_tools::shell_folder),
            temporary: sepulkit_tools::temporary_folder(shell),
        }
    }

    /// Finds what else counts where a call is at work, with what the agent knows by now.
    fn instructions(&self) -> Arc<FindInstructions> {
        let (folder, known) = (self.folder.clone(), self.agent.agent().known_instructions());
        let sent_from = self.marks.sent_from.clone();
        // A command can go on for longer than its host.
        let host = Arc::downgrade(&self.host);
        Arc::new(move |places| {
            host.upgrade().map_or_else(Vec::new, |host| {
                host.instructions(&folder, sent_from.as_ref(), places, &known)
            })
        })
    }

    /// The same for extensions.
    pub fn whereabouts(&self) -> extensions::Place {
        extensions::Place {
            session: self.id,
            folder: self.folder.clone(),
            trusted: self.is_trusted(),
            is_far: self.is_far,
        }
    }

    fn is_trusted(&self) -> bool {
        self.host.is_trusted(&self.folder)
    }

    fn scratch(&mut self) -> Result<PathBuf, StoreError> {
        if let Some(scratch) = &self.scratch {
            return Ok(scratch.clone());
        }
        let scratch = self.host.store.scratch(self.id)?;
        Ok(self.scratch.insert(scratch).clone())
    }

    pub fn add_file(&mut self, piece: &AddFile) -> Result<AddedFile, Fault> {
        let folder = self.scratch()?;
        crate::files::add(&folder, piece)
    }

    pub fn is_at_rest(&self) -> bool {
        self.agent.agent().is_at_rest()
    }

    // Another version of Sepulkit.

    /// Whether the agent may go on depends on that, and maybe it has to know something about it.
    pub fn look_at_change(&mut self) {
        let host = self.host.clone();
        let (handover, memory) = (&host.handover, host.remembered.get());
        for note in handover.notes(&memory, self.id) {
            self.report(Input::Prompt(note));
        }
        let is_held = self.agent.agent().is_on_hold();
        match handover.holds(&memory, self.id) {
            true if !is_held => self.report(Input::Hold),
            false if is_held => {
                self.look_at_limits();
                self.report(Input::Release);
            }
            _ => {}
        }
    }

    pub fn business(&self) -> Business {
        let calls = self.runs.keys();
        let calls = calls.map(|call| (*call, self.title_of(*call)));
        let background = self.agent.agent().background().iter();
        let background = background.map(|it| (it.call, it.title.clone()));
        let calls = calls.chain(background).map(|(id, title)| RunningCall {
            id,
            title,
            can_move: self.host.ongoing.can_move(id),
        });
        Business {
            round: 0,
            session: self.session_uri.clone(),
            is_waiting: self.runs.is_empty() && !self.is_at_rest(),
            calls: calls.collect(),
            unsaved: self.unsaved.as_ref().map(|it| it.problem.clone()),
        }
    }

    /// The agent starts nothing new, and calls return whose commands can go on without them.
    pub fn let_go(&mut self) {
        self.report(Input::Hold);
        self.report(Input::Detach);
        self.changes.watcher.look_no_more();
    }

    /// The calls whose commands go on without them. `None` as long as another one could still become one
    /// of them, or if that isn't saved.
    pub fn on_their_own(&self) -> Option<Vec<ExecutionId>> {
        let is_attached = |call: &ExecutionId| self.host.ongoing.can_move(*call);
        if self.runs.keys().any(is_attached) || !self.is_saved() {
            return None;
        }
        let background = self.agent.agent().background().iter();
        Some(background.map(|it| it.call).collect())
    }

    fn title_of(&self, call: ExecutionId) -> String {
        let id = call.to_string();
        let turn = self.chat.active_turn.iter();
        let mut parts = turn.flat_map(|turn| &turn.response_parts);
        let title = parts.find_map(|part| match part {
            ResponsePart::ToolCall(call) => match &call.tool_call {
                ToolCallState::Running(call) if call.tool_call_id == id => {
                    match &call.invocation_message {
                        StringOrMarkdown::Plain(title) => Some(title.clone()),
                        StringOrMarkdown::Markdown { .. } => None,
                    }
                }
                _ => None,
            },
            _ => None,
        });
        title.unwrap_or_else(|| "A call".into())
    }

    /// Stops waiting for the model. Commands go on.
    pub fn stop_asking(&mut self) {
        if self.runs.is_empty() && !self.is_at_rest() {
            self.interrupt(Input::Interrupt);
        }
    }

    /// Whether it makes sense to wait until more is saved.
    pub fn is_saved(&self) -> bool {
        self.unsaved.is_none() && self.marks_due.is_none_or(|at| at > Instant::now())
    }

    /// Whether nothing would be lost or late if the session was closed.
    pub fn is_idle(&self) -> bool {
        let is_saved = self.unsaved.is_none() && self.marks_due.is_none();
        let is_saved = is_saved && self.changes.is_idle();
        let is_done = self.is_at_rest() && !self.agent.agent().is_unfinished();
        // The agent may still want to keep the conversation in the server's cache.
        let has_plans = self.wake.is_some() || !self.asks.is_empty();
        is_saved && is_done && !has_plans && !self.has_running()
    }

    /// Whether an extension keeps a program running for it.
    pub fn has_running(&self) -> bool {
        !self.host.extensions.all.running(self.id).is_empty()
    }

    pub fn is_watched(&self) -> bool {
        let hub = &self.host.hub;
        hub.is_watched(&self.chat_uri) || hub.is_watched(&self.session_uri)
    }

    // Instructions.

    /// Whether this may start a turn with a fresh stretch, which has the instructions from before.
    /// Reading them takes a while, so not for every prompt.
    fn may_start_stretch(&self, input: &Input) -> bool {
        if self.chat.active_turn.is_some() {
            return false;
        }
        let context = self.agent.agent().context();
        let is_nearly_full = context.used > context.limit / 4 * 3;
        match input {
            Input::Prompt(_) => self.chat.turns.is_empty() || is_nearly_full,
            Input::StartPrompt(_) => is_nearly_full,
            Input::Resume { .. } => true,
            _ => false,
        }
    }

    /// Gives the agent the current instructions and skills. They count when its next stretch
    /// starts. If the user trusts other folders than before, that's with the next request.
    fn read_instructions(&mut self) -> Vec<Customization> {
        self.has_old_instructions = false;
        if self.host.chats.of(self.agent.info()).contains(&self.folder) {
            // Somebody may have tidied up there. Then it's back, empty: the user has never chosen this folder, so they
            // don't have to choose another one.
            if let Err(error) = self.host.chats.make_again(&self.folder) {
                tracing::warn!(session = %self.id, %error, "couldn't bring back the folder of a chat");
            }
        }
        self.is_folder_missing = !self.is_far && !self.folder.is_dir();
        let folder = (!self.is_far).then_some(&*self.folder);
        let sent_from = self.marks.sent_from.as_ref();
        let allows_all = self.allowed.is_some();
        let host = &self.host;
        let prompt = host.system_prompt(self.id, folder, sent_from, allows_all);
        let shown = customizations::show(&prompt);
        self.agent.set_setup(host.setup(Some(prompt)));
        shown
    }

    /// Any call that comes next is checked after this.
    pub fn update_instructions(&mut self) {
        self.host.protect_user_files();
        let customizations = self.read_instructions();
        self.show_customizations(customizations);
    }

    fn show_customizations(&mut self, customizations: Vec<Customization>) {
        if self.state.customizations.as_ref() != Some(&customizations) {
            let action = SessionCustomizationsChangedAction { customizations };
            self.tell_session(StateAction::SessionCustomizationsChanged(action));
        }
    }

    /// Moves the agent to this folder. It gets the instructions that are there. Only the user can want that,
    /// so they vouch for them.
    pub fn enter(&mut self, folder: PathBuf) -> Result<Accepted, Trouble> {
        if !self.save_again() {
            return Err(self.refuse_for_now().into());
        }
        if self.agent.info().folder == folder {
            return Ok(Accepted::Already);
        }
        if self.agent.agent().turn().is_some() {
            return Err(Refusal::Busy.into());
        }
        let (host, allows_all) = (self.host.clone(), self.allowed.is_some());
        let prompt = host.system_prompt(self.id, Some(&folder), None, allows_all);
        let customizations = customizations::show(&prompt);
        let setup = host.setup(Some(prompt));
        let before = host.chats.of(self.agent.info());
        let mut marks = self.marks.clone();
        host.chats.mark(&mut marks, &folder, before);
        marks.moved = true;
        marks.sent_from = None;
        let extra = BTreeMap::from([(Marks::KEY.to_owned(), marks.to_json())]);
        // Until others can see that this one is there.
        let kept = host.chats.keep(&folder)?;
        let output = self.agent.move_to(now(), folder.clone(), setup, extra);
        drop(kept);
        // Even if it isn't saved yet, the agent is there from now on.
        self.marks = marks;
        self.marks_due = None;
        self.folder = folder;
        self.is_folder_missing = false;
        self.is_far = false;
        self.has_old_instructions = false;
        self.show_customizations(customizations);
        let (answer, events) = self.start(output)?;
        self.host.extensions.all.moved(&self.whereabouts());
        self.show(events);
        Ok(answer?.into())
    }

    /// The model of this session, with what's known about it now. The next prompt is for this one.
    pub fn current_model(&self) -> ModelChoice {
        let choice = self.agent.agent().model();
        let current = self.host.remembered.choose_again(choice);
        current.unwrap_or_else(|| choice.clone())
    }

    /// Tells the agent what its model can do now. If the session was imported before anyone knew
    /// the models, or if an earlier version has saved it, it can't know that.
    pub fn refresh_model(&mut self) {
        let current = self.current_model();
        if current == *self.agent.agent().model() {
            return;
        }
        if let Ok((_, events)) = self.give(Input::UseModel(current)) {
            self.show(events);
        }
    }

    // Trouble with the disk.

    fn note_trouble(&mut self, error: &StoreError) {
        let now = Instant::now();
        let session = self.id;
        let unsaved = self.unsaved.get_or_insert_with(|| {
            // The agent keeps what it couldn't save, so nothing is lost if it works later.
            tracing::error!(%session, %error, "couldn't save a step");
            Unsaved {
                problem: String::new(),
                since: now,
                next: now,
                pause: FIRST_SAVE_PAUSE,
                shown_instead_of: None,
            }
        });
        unsaved.problem = error.to_string();
        if unsaved.next <= now {
            unsaved.next = now + unsaved.pause;
            unsaved.pause = (unsaved.pause * 2).min(LONGEST_SAVE_PAUSE);
        }
        if unsaved.shown_instead_of.is_none() && unsaved.since.elapsed() > SHORT_TROUBLE {
            let activity = format!(
                "Waiting, because this session can't be saved. {}",
                unsaved.problem
            );
            unsaved.shown_instead_of = Some(self.chat.activity.clone());
            self.show_activity(Some(activity));
        }
    }

    fn end_trouble(&mut self) {
        let Some(unsaved) = self.unsaved.take() else {
            return;
        };
        let took = unsaved.since.elapsed();
        tracing::info!(session = %self.id, ?took, "the session is saved again");
        // It may be in another folder now.
        self.host.extensions.all.moved(&self.whereabouts());
        if let Some(activity) = unsaved.shown_instead_of {
            self.show_activity(activity);
        }
    }

    fn show_activity(&mut self, activity: Option<String>) {
        let action = ChatActivityChangedAction { activity };
        self.tell_chat(StateAction::ChatActivityChanged(action));
    }

    /// Tries once more to save what couldn't be saved. Returns whether everything is saved.
    fn save_again(&mut self) -> bool {
        if self.unsaved.is_some() {
            let output = self.agent.save_again();
            if let Ok((_, events)) = self.start(output) {
                self.show(events);
            }
        }
        self.unsaved.is_none()
    }

    fn refuse_for_now(&self) -> Fault {
        let problem = self.unsaved.as_ref().map(|it| it.problem.as_str());
        let problem = problem.unwrap_or_default();
        Fault::internal(format!(
            "This session can't be saved at the moment, so it takes nothing new. {problem}"
        ))
    }

    /// Whether the agent has already taken this, but couldn't save it. A client that has lost its
    /// connection asks again.
    pub fn is_late(&self, action: &StateAction) -> bool {
        let mut late = self.late.iter().filter_map(|late| late.asked.as_ref());
        late.any(|(asked, _)| asked == action)
    }

    /// For the client whose action couldn't be saved.
    pub fn answer_later(&mut self, answer: Answer) {
        self.late.push(Late {
            asked: self.echo.take(),
            answer: Some(answer),
            until: Instant::now() + LONGEST_WAIT,
        });
    }

    pub fn answer_late_ones(&mut self) {
        let hub = &self.host.hub;
        let Some(unsaved) = &self.unsaved else {
            for answer in self.late.drain(..).filter_map(|late| late.answer) {
                answer.send(hub, Ok(Accepted::Done));
            }
            return;
        };
        let is_over = |late: &&mut Late| late.until <= Instant::now();
        for late in self.late.iter_mut().filter(is_over) {
            let (counts, problem) = ("but it still counts as soon as it is.", &unsaved.problem);
            match late.answer.take() {
                // Whoever has clicked has nothing that could be sent again.
                Some(Answer::Extension(answer)) => {
                    let _ = answer.send(Err(format!(
                        "The prompt isn't saved yet, {counts} {problem}"
                    )));
                }
                Some(answer) => {
                    let message = format!(
                        "This isn't saved yet, {counts} To send it again, use the same ID. {problem}"
                    );
                    answer.send(hub, Err(Fault::internal(message)));
                }
                None => {}
            }
        }
        self.late
            .retain(|late| late.asked.is_some() || late.answer.is_some());
    }

    // Time.

    /// When there's something to do although nobody asks.
    pub fn next_time(&self) -> Option<Instant> {
        let wake = self.wake.as_ref().map(|wake| {
            // The clock may be set, or the computer may sleep. So better look often.
            let wait = wake.at.since(now()).min(Duration::from_secs(5));
            Instant::now() + wait
        });
        let output = self.runs.values().filter_map(|run| run.show_at);
        let save = self.unsaved.as_ref().map(|unsaved| unsaved.next);
        let late = self.late.iter().filter(|late| late.answer.is_some());
        let consulting = self.consulting.as_ref().filter(|it| !it.is_shown);
        let consulting = consulting.map(|it| it.since + SHORT_ADVICE);
        let times = output.chain(wake).chain(save).chain(self.next_save());
        let times = times.chain(self.settle_at).chain(consulting);
        let times = times.chain(self.watch.next_look());
        let times = times.chain(self.changes.next_time());
        times.chain(late.map(|late| late.until)).min()
    }

    pub fn on_time(&mut self) {
        let at = Instant::now();
        // If the clock was set back, nobody knows how long it still is. The agent finds out.
        let is_over = |wake: &Wake| wake.at <= now() || wake.since > now();
        if self.wake.as_ref().is_some_and(is_over) {
            self.wake = None;
            self.report(Input::Wake);
        }
        if self.unsaved.as_ref().is_some_and(|it| it.next <= at) {
            self.save_again();
        }
        if let Some(consulting) = &mut self.consulting
            && !consulting.is_shown
            && consulting.since + SHORT_ADVICE <= at
        {
            consulting.is_shown = true;
            self.show_activity(Some("Waiting for extensions".into()));
        }
        if self.has_old_instructions {
            self.update_instructions();
        }
        self.look_at_background();
        self.look_at_changes();
        let is_due = |run: &Running| run.show_at.is_some_and(|due| due <= at);
        let due = self.runs.iter().filter(|(_, run)| is_due(run));
        let due: Vec<ExecutionId> = due.map(|(call, _)| *call).collect();
        for call in due {
            self.show_output(call);
        }
    }

    /// What was [saved quickly](Care::Quick) has to survive a power cut soon, too. Waits for the disk, so this only
    /// happens when nothing else `is_waiting`. Mostly, there's nothing left to do, because something else was saved in
    /// the meantime.
    pub fn settle(&mut self, is_waiting: bool) {
        if !self.agent.is_at_risk() {
            self.settle_at = None;
            return;
        }
        let now = Instant::now();
        let at = *self.settle_at.get_or_insert(now + SETTLE_AFTER);
        if at > now || is_waiting {
            return;
        }
        self.settle_at = match self.agent.settle() {
            Ok(()) => None,
            Err(error) => {
                tracing::warn!(session = %self.id, %error, "couldn't wait for the disk");
                Some(now + LONGEST_SAVE_PAUSE)
            }
        };
    }

    /// They're saved right before the [list and the phone hear of it](Self::sync). So these never say anything that isn't
    /// true any more once the host was killed. But nobody waits for the disk, that's for [later](Self::settle).
    pub fn marks_have_changed(&mut self) {
        self.marks_due.get_or_insert_with(Instant::now);
    }

    /// When to save the marks. If the agent can't save anything at the moment, this wouldn't work either.
    fn next_save(&self) -> Option<Instant> {
        self.marks_due.filter(|_| self.unsaved.is_none())
    }

    /// The user wants this, so nobody hears of it before it's on the disk. Otherwise, it could be undone.
    pub fn save_decision(&mut self, decide: impl FnOnce(&mut Marks)) -> Result<(), Fault> {
        let before = self.marks.clone();
        decide(&mut self.marks);
        if self.save_marks(Care::Sync) {
            return Ok(());
        }
        self.marks = before;
        Err(Fault::internal("This can't be saved at the moment."))
    }

    /// Returns whether it has worked. If not, it's done later.
    pub fn save_marks(&mut self, care: Care) -> bool {
        let mut marks = self.marks.clone();
        // The end of a turn is news again, whatever the user has seen of it before. So if the host dies right after the
        // end, the next one knows that, too.
        let is_over = self.agent.agent().turn().is_none();
        marks.read &= is_over;
        marks.chat_read &= is_over;
        let marks = marks.to_json();
        self.marks_due = match self.agent.set_extra(Marks::KEY, Some(marks), care) {
            Ok(()) => None,
            Err(error) => {
                tracing::warn!(session = %self.id, %error, "couldn't save the marks of a session");
                Some(Instant::now() + LONGEST_SAVE_PAUSE)
            }
        };
        self.marks_due.is_none()
    }

    // What clients see.

    pub fn show(&mut self, mut events: Vec<Event>) {
        if !events.is_empty() {
            self.watch.has_news();
        }
        self.show_waiting_first(&mut events);
        let mut is_steered = false;
        let mut has_new_model = false;
        for event in events {
            self.note_who_has_asked(&event, is_steered);
            if let Event::TurnEnded { end, .. } = &event {
                is_steered = *end == TurnEnd::Steered;
            }
            match &event {
                Event::TurnStarted {
                    turn,
                    at,
                    message,
                    model,
                    extra,
                    work,
                    ..
                } => {
                    self.model.clone_from(&model.model);
                    // It came with this prompt. An agent only chooses for the one that it gives work to.
                    if std::mem::take(&mut has_new_model) && !prompts::is_from_agent(extra) {
                        self.prefer(model.clone());
                    }
                    // Another stretch may start in the middle of the turn.
                    self.has_old_instructions = true;
                    self.watch_turn(*turn, *at, Some(message), extra);
                    self.turn_starts(*turn, extra, *work);
                    self.note_who_waits(message, extra, *work);
                }
                Event::TurnResumed { turn } => {
                    self.watch_turn(*turn, now(), None, &Value::Null);
                }
                Event::Summarising { .. } => self.has_old_instructions = true,
                Event::ModelChosen(_) => has_new_model = true,
                _ => {}
            }
            // While the model writes, nothing is known yet.
            let is_writing = matches!(
                event,
                Event::TextAdded { .. }
                    | Event::ArgumentsAdded { .. }
                    | Event::ThinkingEnded { .. }
            );
            self.gauges.is_old |= !is_writing;
            let starts = matches!(event, Event::TurnStarted { .. } | Event::TurnResumed { .. });
            let ends = matches!(event, Event::TurnEnded { .. });
            // Whoever looks at a session may say so a moment late, when its next turn is already
            // running. So the end of that one is news again.
            if (starts || ends) && self.marks.read {
                if let Some(before) = &mut self.marks.read_before_run {
                    // By now, they have seen what was here before the run.
                    *before = true;
                }
                self.set_read(false);
            }
            if starts {
                let is_users = match &event {
                    Event::TurnStarted { extra, .. } => !prompts::is_from_agent(extra),
                    _ => true,
                };
                self.want_back(is_users);
            }
            let title = match &event {
                Event::TurnStarted { message, .. } if self.agent.info().title.is_empty() => {
                    automatic_title(message)
                }
                _ => None,
            };
            if let Event::TurnEnded { end, .. } = &event {
                let host = &self.host;
                host.handover.turn_ended(host, self.id, end);
                if let TurnEnd::Failed(failure) = end
                    && failure.kind == FailureKind::SignInNeeded
                {
                    host.sign_in_has_ended(self.sign_in, &failure.message);
                }
            }
            let ended = match &event {
                Event::TurnEnded { end, .. } => Some(end.clone()),
                _ => None,
            };
            self.tell_automation(&event);
            let show = Show {
                talk: self.id.into(),
                chat: &self.chat,
                model: &self.model,
                now: now(),
            };
            for action in show.event(event) {
                self.tell_chat(action);
            }
            if let Some(end) = ended {
                self.turn_has_ended(&end);
            }
            if let Some(title) = title
                // The next message would become the title if a power cut undid this.
                && let Err(error) = self.agent.set_title(title, Care::Quick)
            {
                tracing::warn!(session = %self.id, %error, "couldn't save a title");
            }
        }
        self.look_at_runs();
        self.look_at_new_cost();
    }

    /// If nothing is running, a prompt starts at once. But a client that has added it to the
    /// queue expects to see it there first.
    fn show_waiting_first(&self, events: &mut Vec<Event>) {
        let late = self.late.iter().filter_map(|late| late.asked.as_ref());
        for (asked, _) in self.echo.iter().chain(late) {
            let StateAction::ChatPendingMessageSet(asked) = asked else {
                continue;
            };
            let id = names::prompt_id(&asked.id);
            let starts = |event: &Event| matches!(event, Event::TurnStarted { turn, waited: false, .. } if *turn == id);
            if let Some(index) = events.iter().position(starts)
                && let Event::TurnStarted {
                    message,
                    model,
                    extra,
                    waited,
                    ..
                } = &mut events[index]
            {
                *waited = true;
                let model = asked.message.model.as_ref().map(|_| model.clone());
                let waiting = Prompt {
                    id,
                    message: message.clone(),
                    delivery: prompts::delivery(asked.kind),
                    model,
                    extra: extra.clone(),
                    work: None,
                    from_agent: false,
                    by: None,
                    ended: None,
                    silent: None,
                    missing: None,
                };
                events.insert(index, Event::PromptWaiting(waiting));
            }
        }
    }

    /// New sessions get the model that the user has chosen last.
    pub fn prefer(&self, model: ModelChoice) {
        if let Err(fault) = self.host.prefer(model) {
            tracing::warn!("couldn't remember the chosen model: {}", fault.message);
        }
    }

    pub fn tell_chat(&mut self, action: StateAction) {
        let origin = self.origin_of(&action);
        let outcome = apply_action_to_chat(&mut self.chat, &action);
        self.complain(&outcome, &action);
        // Everyone else has all of them, but here one is enough.
        let old = self.chat.turns.len().saturating_sub(1);
        self.chat.turns.drain(..old);
        self.update_list();
        let hub = &self.host.hub;
        hub.publish(&self.chat_uri, &action, origin.as_ref());
    }

    pub fn tell_session(&mut self, action: StateAction) {
        let origin = self.origin_of(&action);
        let outcome = apply_action_to_session(&mut self.state, &action);
        self.complain(&outcome, &action);
        self.update_list();
        let hub = &self.host.hub;
        hub.publish(&self.session_uri, &action, origin.as_ref());
    }

    /// Whoever hears of a change may ask for the list at once, and has to find it there.
    pub fn update_list(&self) -> SessionSummary {
        let activity = self.chat.activity.clone();
        let source = self.source.as_ref();
        let add = |extra: &mut SessionExtra| {
            extra.background = self.in_background();
            self.host.show_rest(&self.marks, source, extra);
        };
        let info = self.agent.info();
        let chats = &self.host.chats;
        let mut summary = summary::summary(chats, info, &self.marks, source, activity, add);
        for chat in summary.chats.iter_mut().flatten() {
            // The marks only follow at the end of the step.
            chat.status = Some(self.chat.status);
        }
        self.host.sessions.remember(self.id, summary.clone());
        summary
    }

    /// An action that changes nothing is a mistake of ours.
    fn complain(&self, outcome: &ReduceOutcome, action: &StateAction) {
        if !matches!(outcome, ReduceOutcome::Applied) {
            tracing::warn!(session = %self.id, ?outcome, ?action, "an action had no effect");
            debug_assert!(false, "an action had no effect: {outcome:?} {action:?}");
        }
    }

    /// The client whose action has led to this one.
    fn origin_of(&mut self, action: &StateAction) -> Option<ActionOrigin> {
        let late = self.late.iter_mut().map(|late| &mut late.asked);
        let asked = [&mut self.echo, &mut self.stopping].into_iter();
        for asked in asked.chain(late) {
            if let Some((_, origin)) = asked.take_if(|(sent, _)| is_echo(sent, action)) {
                return Some(origin);
            }
        }
        None
    }

    pub fn has_output(&mut self, call: ExecutionId) {
        let Some(run) = self.runs.get_mut(&call) else {
            return;
        };
        let next = run.shown.map(|shown| shown + OUTPUT_PAUSE);
        match next.filter(|next| *next > Instant::now()) {
            Some(next) => run.show_at = Some(next),
            None => self.show_output(call),
        }
    }

    fn show_output(&mut self, call: ExecutionId) {
        let Some(run) = self.runs.get_mut(&call) else {
            return;
        };
        run.show_at = None;
        run.shown = Some(Instant::now());
        let text = run.output.take();
        let Some(turn) = &self.chat.active_turn else {
            return;
        };
        self.tell_chat(StateAction::ChatToolCallContentChanged(
            ChatToolCallContentChangedAction {
                turn_id: turn.id.clone(),
                tool_call_id: call.to_string(),
                meta: None,
                content: vec![ToolResultContent::Text(ToolResultTextContent { text })],
            },
        ));
    }

    /// Everything that follows from the chat and the agent: the session, and the list of all
    /// sessions.
    pub fn sync(&mut self) {
        // The end of a turn or a new one can change these, too.
        let status = SessionStatus(self.chat.status);
        let is_read = status.contains(SessionStatus::IsRead);
        if is_read != self.marks.chat_read {
            self.marks.chat_read = is_read;
            self.marks_have_changed();
        }
        if self.next_save().is_some_and(|due| due <= Instant::now()) {
            self.save_marks(Care::Quick);
        }
        let summary = self.update_list();
        let activity = self.chat.activity.clone();

        if self.state.title != summary.title {
            let title = summary.title.clone();
            self.tell_session(StateAction::SessionTitleChanged(
                SessionTitleChangedAction { title },
            ));
        }
        self.sync_folder(&summary);
        self.sync_background();
        self.sync_chat();
        self.sync_questions();
        if self.state.activity != activity {
            let action = SessionActivityChangedAction { activity };
            self.tell_session(StateAction::SessionActivityChanged(action));
        }
        let is_archived = SessionStatus(summary.status).contains(SessionStatus::IsArchived);
        if SessionStatus(self.state.status).contains(SessionStatus::IsArchived) != is_archived {
            let action = SessionIsArchivedChangedAction { is_archived };
            self.tell_session(StateAction::SessionIsArchivedChanged(action));
        }
        // Nothing in AHP says that a session isn't working any more. Clients look at its chats
        // for that. But those who come later should get the truth.
        self.state.status = summary.status;

        if let Some(changes) = summary::changes(&self.summary, &summary) {
            let params = SessionSummaryChangedParams {
                channel: ROOT_RESOURCE_URI.into(),
                session: self.session_uri.clone(),
                changes,
            };
            let hub = &self.host.hub;
            hub.notify(ROOT_RESOURCE_URI, "root/sessionSummaryChanged", &params);
            self.summary = summary;
        }
        self.sync_need();

        // This comes last, because it reads on the disk what the session has cost, and nothing above needs that.
        self.look_at_gauges();
        let meta = self.meta();
        // The agent already works with a model that may not be saved yet.
        if self.unsaved.is_none() && self.state.meta != meta {
            self.tell_session(StateAction::SessionMetaChanged(SessionMetaChangedAction {
                meta,
            }));
        }
    }

    fn sync_need(&mut self) {
        let (last, running) = (self.chat.turns.last(), self.chat.active_turn.as_ref());
        let unseen = self.marks.unseen.as_ref();
        let need = notices::need(&self.summary, last, running, unseen);
        if self.need.as_ref() != Some(&need) {
            self.host.notices.set(&self.host, self.id, need.clone());
            self.need = Some(need);
        }
    }

    fn sync_folder(&mut self, summary: &SessionSummary) {
        let folder = |folders: &Option<Vec<Uri>>| folders.iter().flatten().next().cloned();
        let old = folder(&self.state.working_directories);
        let new = folder(&summary.working_directories);
        if old == new {
            return;
        }
        let action = match (old, new) {
            (Some(directory), Some(replacement)) => {
                Some(StateAction::SessionWorkingDirectoryReplaced(
                    SessionWorkingDirectoryReplacedAction {
                        directory,
                        replacement,
                    },
                ))
            }
            // An imported session may not have had one.
            (None, Some(directory)) => Some(StateAction::SessionWorkingDirectorySet(
                SessionWorkingDirectorySetAction { directory },
            )),
            (_, None) => None,
        };
        action.into_iter().for_each(|it| self.tell_session(it));
        // AHP has no action for this.
        self.state.project.clone_from(&summary.project);
    }

    fn sync_chat(&mut self) {
        let new = chat_summary(&self.chat);
        let Some(old) = self.state.chats.first().filter(|old| **old != new) else {
            return;
        };
        let action = if old.activity.is_some() && new.activity.is_none() {
            // A partial change can't clear it. This replaces the whole entry.
            StateAction::SessionChatAdded(SessionChatAddedAction { summary: new })
        } else {
            let changes = PartialChatSummary {
                status: Some(new.status).filter(|status| *status != old.status),
                activity: new.activity.filter(|it| Some(it) != old.activity.as_ref()),
                modified_at: Some(new.modified_at).filter(|at| *at != old.modified_at),
                ..PartialChatSummary::default()
            };
            let chat = self.chat_uri.clone();
            StateAction::SessionChatUpdated(SessionChatUpdatedAction { chat, changes })
        };
        self.tell_session(action);
    }

    fn sync_questions(&mut self) {
        let new = self.questions();
        let old = self.state.input_needed.clone().unwrap_or_default();
        for request in old.iter().filter_map(question_id) {
            if !new.iter().any(|it| question_id(it) == Some(request)) {
                let id = request.to_owned();
                let action = SessionInputNeededRemovedAction { id };
                self.tell_session(StateAction::SessionInputNeededRemoved(action));
            }
        }
        for request in new.into_iter().filter(|request| !old.contains(request)) {
            let action = Box::new(SessionInputNeededSetAction { request });
            self.tell_session(StateAction::SessionInputNeededSet(action));
        }
    }

    /// The calls that need the user's approval.
    fn questions(&self) -> Vec<SessionInputRequest> {
        let turn = self.chat.active_turn.iter();
        let calls = turn.flat_map(|turn| {
            let parts = turn.response_parts.iter();
            parts.map(move |part| (&turn.id, part))
        });
        calls
            .filter_map(|(turn, part)| match part {
                ResponsePart::ToolCall(call) => match &call.tool_call {
                    ToolCallState::PendingConfirmation(call) => Some((turn, call)),
                    _ => None,
                },
                _ => None,
            })
            .map(|(turn, call)| {
                SessionInputRequest::ToolConfirmation(SessionToolConfirmationRequest {
                    id: call.tool_call_id.clone(),
                    chat: self.chat_uri.clone(),
                    turn_id: turn.clone(),
                    tool_call: ToolCallConfirmationState::PendingConfirmation(call.clone()),
                })
            })
            .collect()
    }

    fn look_at_gauges(&mut self) {
        if std::mem::take(&mut self.gauges.is_old) {
            self.look_at_cost_now();
        }
    }

    pub fn look_at_cost_now(&mut self) {
        let before = self.gauges.so_far;
        self.read_gauges();
        if let Some(before) = before {
            self.pass_cost_on(before);
        }
    }

    /// What the session had cost by the last look. `None` if nobody could find out yet.
    pub fn cost_so_far(&self) -> Option<message::Cost> {
        self.gauges.so_far
    }

    fn read_gauges(&mut self) {
        let context = self.agent.agent().context();
        self.gauges.context = Some(Context {
            used: context.used,
            // The agent may only learn it with the next prompt.
            limit: context.limit.min(self.current_model().context_limit()),
        });
        let spent = self.agent.cost().and_then(|spent| {
            let is_kept = spent.is_some_and(|spent| spent.kept.is_some());
            let times = is_kept.then(|| self.agent.times_kept()).transpose()?;
            Ok((spent, times.unwrap_or_default()))
        });
        match spent {
            Ok((spent, times)) => {
                self.gauges.so_far = Some(spent.map_or(together::NOTHING, |spent| spent.all));
                self.gauges.cost = spent.map(|spent| show::cost(spent.all));
                let kept = spent.and_then(|spent| spent.kept).map(show::cost);
                if self.gauges.cost_of_keeping != kept {
                    self.host.extensions.costs_grow(self.id);
                }
                self.gauges.cost_of_keeping = kept;
                let (known, chosen) = (&self.host.remembered, self.current_model().model);
                let saved = |model: Option<&str>, used: &Usage| {
                    known.saved_by_cache(model.unwrap_or(&chosen), used)
                };
                self.gauges.use_of_keeping = kept::use_of(&times, saved);
            }
            Err(error) => {
                tracing::warn!(session = %self.id, %error, "couldn't find out what a session costs");
            }
        }
    }

    fn meta(&self) -> Option<ahp_types::common::JsonObject> {
        let import = self.source.as_ref().map(|source| {
            let mut import = summary::import(self.agent.info(), source);
            let problem = self.import_problem.as_ref().map(|problem| {
                format!(
                    "There's more in this session by now, but it couldn't be imported. {problem}"
                )
            });
            import.problem = problem.or(import.problem);
            import
        });
        let model = self.current_model();
        // If the server has forgotten the conversation, another level costs nothing on top.
        let is_cached = self.agent.agent().is_cached(now());
        let context = self.gauges.context.filter(|_| is_cached);
        let known = &self.host.remembered;
        let of_new_level = context.and_then(|it| known.cost_of_new_effort(&model.model, it.used));
        let chat_folders = self.host.chats.of(self.agent.info());
        let mut extra = SessionExtra {
            trusted: Some(self.is_trusted()),
            locked: !self.is_trusted() && self.knows_lock() && self.host.can_lock(&self.folder),
            model: Some(models::selection(&model)),
            damaged: None,
            model_missing: self.is_model_missing(),
            folder_missing: self.is_folder_missing,
            is_chat: self.is_chat(),
            chat_folder: chat_folders.first().map(|folder| files::uri(folder)),
            import,
            started_by: self.marks.started_by.clone(),
            held: self.held(),
            for_agents: self.marks.for_agents,
            allows_all: self.marks.allow_all.map(|said| said.on),
            for_all_runs: false,
            only_run: self.is_only_for_run(),
            run_result: self.marks.result_of_run(),
            context: self.gauges.context,
            cost: self.gauges.cost.clone(),
            cost_of_keeping: self.gauges.cost_of_keeping.clone(),
            use_of_keeping: self.gauges.use_of_keeping.clone(),
            together: self.together(),
            cost_of_new_level: of_new_level.map(show::cost),
            time_zone: self.marks.zone.clone(),
            background: self.in_background(),
        };
        let source = self.source.as_ref();
        self.host.show_rest(&self.marks, source, &mut extra);
        extension::to_meta(&extra)
    }

    /// Whether it isn't about a project.
    pub fn is_chat(&self) -> bool {
        let folder = &self.agent.info().folder;
        self.host.chats.find(folder).is_some()
    }

    /// The names of the prompts that only go on if the user wants that.
    fn held(&self) -> Vec<String> {
        let agent = self.agent.agent();
        let is_held = |it: &&Prompt| !it.delivery.is_note() && agent.is_broken_off(it.work);
        let held = agent.waiting().iter().filter(is_held);
        held.map(|it| prompts::name(it.id, &it.extra)).collect()
    }

    /// Whether the user has to choose another one first.
    pub fn is_model_missing(&self) -> bool {
        let model = &self.agent.agent().model().model;
        self.host.remembered.has_model(model) == Some(false)
    }

    pub fn set_read(&mut self, is_read: bool) {
        self.marks.read = is_read;
        if is_read {
            self.marks.unseen = None;
        }
        self.marks_have_changed();
        let action = SessionIsReadChangedAction { is_read };
        self.tell_session(StateAction::SessionIsReadChanged(action));
    }

    pub fn set_archived(&mut self, is_archived: bool) {
        self.marks.archived = Some(is_archived);
        self.marks_have_changed();
        self.show_archived(is_archived);
    }

    pub fn show_archived(&mut self, is_archived: bool) {
        let action = SessionIsArchivedChangedAction { is_archived };
        self.tell_session(StateAction::SessionIsArchivedChanged(action));
    }

    /// Somebody goes on with a session that was archived in the program that it comes from. So it
    /// isn't archived any more, and everyone gets to know that. What repeats there only goes on if that's the
    /// user.
    fn want_back(&mut self, is_users: bool) {
        if self.is_archived() && self.marks.archived.is_none() {
            self.marks.brought_back = !is_users;
            self.set_archived(false);
            self.tell_automations(match is_users {
                true => automations::Whereabouts::InList,
                false => automations::Whereabouts::BroughtBack,
            });
        }
    }
}

/// While a session is imported, clients see something else.
impl Open {
    /// Whether an import may add something to this session. Not if the user has gone on with it in
    /// Sepulkit.
    pub fn may_be_replaced(&self) -> bool {
        let info = self.agent.info();
        let source = self.source.as_ref();
        self.is_idle() && source.is_some_and(|source| !summary::has_gone_on(info, source))
    }

    /// Closes the session. Returns what clients go on seeing, if there are any.
    pub fn into_view(self) -> Option<View> {
        if !self.is_watched() {
            // Whoever comes back later gets everything anew.
            self.host.hub.reset(&self.chat_uri);
            self.host.hub.reset(&self.session_uri);
            return None;
        }
        Some(View {
            session: self.session_uri,
            chat: self.chat,
            state: self.state,
            summary: self.summary,
            clients: self.clients,
            is_recent: false,
        })
    }

    /// Clients have seen this until now. Tells them everything that's different.
    pub fn take_over(&mut self, view: View) {
        let chat = std::mem::replace(&mut self.chat, view.chat);
        let state = std::mem::replace(&mut self.state, view.state);
        self.clients = view.clients;
        // Whoever has asked for the list in the meantime has got this.
        self.summary = view.summary;
        if let Err(error) = self.compare_turns() {
            tracing::error!(session = %self.id, %error, "couldn't compare the turns of a session");
            self.host.hub.reset(&self.chat_uri);
        }
        // The older ones are on the disk now.
        let old = self.chat.turns.len().saturating_sub(1);
        self.chat.turns.drain(..old);
        self.chat.turns_next_cursor = None;
        if self.chat.activity != chat.activity {
            self.show_activity(chat.activity.clone());
        }
        self.show_customizations(state.customizations.clone().unwrap_or_default());
        // The first one is the chat with the agent.
        for new in state.chats.iter().skip(1) {
            if !self.state.chats.contains(new) {
                let summary = new.clone();
                let action = SessionChatAddedAction { summary };
                self.tell_session(StateAction::SessionChatAdded(action));
            }
        }
        let is_gone = |chat: &Uri| !state.chats.iter().any(|new| new.resource == *chat);
        let known = self.state.chats.iter().skip(1).map(|chat| &chat.resource);
        let gone: Vec<Uri> = known.filter(|chat| is_gone(chat)).cloned().collect();
        for chat in gone {
            let action = SessionChatRemovedAction { chat };
            self.tell_session(StateAction::SessionChatRemoved(action));
        }
        // It follows from the rest what else there is to say.
        self.sync();
        if self.chat.status != chat.status || self.chat.draft != chat.draft {
            // AHP has no action for that. It's rare enough.
            tracing::debug!(session = %self.id, "clients get a chat once more");
            self.host.hub.reset(&self.chat_uri);
            self.chat = chat;
        }
    }

    /// Gives everyone the newest turns, unless they have them already.
    fn compare_turns(&mut self) -> Result<(), StoreError> {
        let reader = self.host.store.read(self.id)?;
        let oldest = self
            .chat
            .turns
            .first()
            .map(|turn| names::prompt_id(&turn.id));
        let mut page = history::back_to(&reader, self.id.into(), oldest)?;
        if page.turns == self.chat.turns {
            return Ok(());
        }
        // Whoever has got more than that shouldn't lose too much.
        page.fill(&reader, self.id.into())?;
        let was_read = SessionStatus(self.chat.status).contains(SessionStatus::IsRead);
        let turns_next_cursor = page.cursor();
        let mut turns = page.turns;
        let oldest = turns.first().map(|turn| turn.id.clone());
        // It takes the end of a turn to show that the session has failed.
        let failed = turns.pop_if(|turn| turn.state == TurnState::Error);
        let actions = [
            StateAction::ChatTruncated(ChatTruncatedAction { turn_id: None }),
            StateAction::ChatTurnsLoaded(ChatTurnsLoadedAction {
                turns,
                turns_next_cursor,
            }),
        ];
        for action in &actions {
            let outcome = apply_action_to_chat(&mut self.chat, action);
            self.complain(&outcome, action);
        }
        let hub = &self.host.hub;
        hub.replace_turns(&self.chat_uri, &actions, &oldest);
        for action in failed.iter().flat_map(show::once_more) {
            self.tell_chat(action);
        }
        if was_read && failed.is_some() {
            let action = ChatIsReadChangedAction { is_read: true };
            self.tell_chat(StateAction::ChatIsReadChanged(action));
        }
        Ok(())
    }
}

pub fn now() -> Timestamp {
    SystemTime::now().into()
}

fn question_id(request: &SessionInputRequest) -> Option<&str> {
    match request {
        SessionInputRequest::ToolConfirmation(request) => Some(&request.id),
        _ => None,
    }
}

/// Whether this action is what a client gets back for the one it has sent.
fn is_echo(sent: &StateAction, told: &StateAction) -> bool {
    use StateAction as A;
    match (sent, told) {
        (A::ChatTurnStarted(sent), A::ChatTurnStarted(told)) => sent.turn_id == told.turn_id,
        (A::ChatTurnStarted(sent), A::ChatPendingMessageSet(told)) => sent.turn_id == told.id,
        (A::ChatPendingMessageSet(sent), A::ChatPendingMessageSet(told)) => sent.id == told.id,
        (A::ChatPendingMessageRemoved(sent), A::ChatPendingMessageRemoved(told)) => {
            sent.id == told.id
        }
        (A::ChatQueuedMessagesReordered(_), A::ChatQueuedMessagesReordered(_)) => true,
        (A::ChatToolCallConfirmed(sent), A::ChatToolCallConfirmed(told)) => {
            sent.tool_call_id == told.tool_call_id
        }
        (A::ChatTurnCancelled(sent), A::ChatTurnCancelled(told)) => sent.turn_id == told.turn_id,
        (A::ChatTurnResume(sent), A::ChatTurnResume(told)) => sent.turn_id == told.turn_id,
        (A::SessionActiveClientSet(sent), A::SessionActiveClientSet(told)) => {
            sent.active_client.client_id == told.active_client.client_id
        }
        _ => sent == told,
    }
}

/// The first line of the first prompt.
fn automatic_title(message: &UserMessage) -> Option<String> {
    let mut lines = message.parts.iter().filter_map(|part| match part {
        message::Part::Text(text) => text.lines().map(str::trim).find(|line| !line.is_empty()),
        message::Part::Image { .. } | message::Part::File { .. } => None,
    });
    let line = for_people(lines.next()?);
    let Some((end, _)) = line.char_indices().nth(LONGEST_AUTOMATIC_TITLE) else {
        return Some(line);
    };
    let start = &line[..end];
    let words = start.rsplit_once(' ').map_or(start, |(words, _)| words);
    Some(format!("{}…", words.trim_end()))
}

/// If the user adds a file or mentions another session, the agent gets the whole path or the ID.
/// For people, the name says more.
fn for_people(line: &str) -> String {
    let mut parts = line.split(" (Sepulkit session ");
    let mut line = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        line.push_str(part.split_once(')').map_or("", |(_, rest)| rest));
    }
    let parts: Vec<&str> = line.split('`').collect();
    let last = parts.len() - 1;
    let mut short = String::new();
    for (index, part) in parts.iter().enumerate() {
        // Every second one is code, but only if there's a mark after it, too.
        match name_of(part).filter(|_| index % 2 == 1 && index < last) {
            Some(name) => short.push_str(name),
            None if index % 2 == 1 && index < last => short.push_str(&format!("`{part}`")),
            None if index % 2 == 1 => short.push_str(&format!("`{part}")),
            None => short.push_str(part),
        }
    }
    short
}

/// The name at the end of a whole path. `None` if it's something else.
fn name_of(path: &str) -> Option<&str> {
    let is_separator = |it: char| it == '/' || it == '\\';
    let has_drive =
        matches!(path.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic());
    // With only one slash, it's more likely a command, such as `/review`.
    let is_whole =
        has_drive || path.starts_with(is_separator) && path.matches(is_separator).count() > 1;
    path.rsplit(is_separator)
        .find(|it| !it.is_empty())
        .filter(|_| is_whole)
}

#[cfg(test)]
mod tests {
    use std::thread;

    use sepulkit_core::{
        agent::Delivery,
        message::{Author, Part},
    };

    use super::{
        super::testing::{Testing, prompt},
        *,
    };

    #[test]
    fn what_was_saved_quickly_gets_to_the_disk_when_nothing_else_is_waiting() {
        let mut testing = Testing::new();
        testing.turn();
        let open = &mut testing.open;
        open.sync();
        assert!(open.marks_due.is_none() && open.agent.is_at_risk());
        open.settle(false);
        assert!(open.agent.is_at_risk(), "clients have only just heard");
        let soon = Instant::now() + SETTLE_AFTER;
        assert!(open.next_time().is_some_and(|at| at <= soon));
        thread::sleep(SETTLE_AFTER);
        open.settle(true);
        assert!(open.agent.is_at_risk(), "something else is waiting");
        open.settle(false);
        assert!(!open.agent.is_at_risk());

        // If something else gets to the disk before that, this goes with it.
        open.set_read(true);
        open.sync();
        open.settle(false);
        assert!(open.settle_at.is_some());
        let next = Input::Prompt(prompt(Author::User, Delivery::Queue));
        assert!(open.pass_on(next).is_ok());
        open.settle(true);
        assert!(open.settle_at.is_none());
    }

    #[test]
    fn a_title_is_the_start_of_the_prompt() {
        let title = |text: &str| {
            automatic_title(&UserMessage {
                author: Author::User,
                parts: vec![Part::Text(text.into())],
            })
        };
        assert_eq!(
            title("\n  Fix the tests\nplease"),
            Some("Fix the tests".into())
        );
        assert_eq!(title(" \n"), None);
        let long = title(&"wörter ".repeat(20)).unwrap();
        assert!(long.ends_with("wörter…"), "{long}");
        assert!(long.chars().count() <= LONGEST_AUTOMATIC_TITLE + 1);
        assert_eq!(title(&"x".repeat(100)).unwrap().chars().count(), 61);
    }

    #[test]
    fn a_title_has_names_and_not_paths() {
        for (line, title) in [
            (r"`D:\a\b c\note.txt` Look at it", "note.txt Look at it"),
            (
                "Compare `/srv/a/x.rs` and `/srv/b/y.rs`",
                "Compare x.rs and y.rs",
            ),
            (r"What's in `\\server\share\`?", "What's in share?"),
            ("Rename `Place` to `Spot`", "Rename `Place` to `Spot`"),
            ("Try `/review` or `cd /`", "Try `/review` or `cd /`"),
            ("One ` alone, /srv/a/b", "One ` alone, /srv/a/b"),
            (
                "Go on with \"Fix it\" (Sepulkit session 0198c2de-7a10) here",
                "Go on with \"Fix it\" here",
            ),
            ("Broken (Sepulkit session 0198", "Broken"),
        ] {
            assert_eq!(for_people(line), title);
        }
    }
}
