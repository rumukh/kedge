//! Turns the events of Copilot into the records of Sepulkit.
//!
//! One event goes in, some records come out. What comes out only depends on the event and on the
//! [`State`]. That one is saved with the session, so the next import goes on as if there had been
//! no break.
//!
//! # What becomes what
//!
//! | Copilot | Sepulkit |
//! |---|---|
//! | A message to the agent, and everything until the next one | A turn |
//! | A message of the assistant | A reply. Empty ones are left out |
//! | A tool call with its start and its end | A call |
//! | A notification, or autopilot telling the agent to go on | A note |
//! | A summary of the conversation | A fresh stretch |
//! | What a sub-agent did | A conversation of its own |
//! | An image, also if it's only a file, or one that a reply names | A blob |
//!
//! Copilot has no event for the end of a turn. It only shows in hindsight, when the next one
//! starts. So a turn stays open here, and [`Converter::ending`] says how it would end now. If the
//! agent wasn't done, nothing has failed: usually it's still at work.
//!
//! The order of the lines is what counts. Every event also names the one before it. That looks like
//! a tree with thousands of branches, but it only means that something was written in between.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use base64::{
    Engine, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use sepulkit_core::{
    agent::{
        CallEnd, CallEnded, Delivery, Entry, Failure, FailureKind, LeftOut, ModelChoice,
        NoteReason, Pictures, Prompt, Record, Stretch, TurnEnd, texts_of,
    },
    blob::BlobId,
    id::{ExecutionId, PromptId, RequestId, SessionId},
    message::{
        self, AssistantMessage, AssistantPart, Author, Cost, CostUnit, InText, Part, Picture,
        StopReason, ToolCall, UserMessage,
    },
    time::Timestamp,
};
use sepulkit_tools::pictures;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    ImportError, Models, Totals,
    calls::{describe, is_read_only},
    choice::Choice,
    event::{self, Event},
    files::read_small,
    names::{Names, blob_id},
    published::{self, PUBLISH},
    words,
};

/// The tool with which the agent says that it's done. Its summary is often the only answer that the
/// user gets.
const DONE: &str = "task_complete";

const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// Where the converter puts what comes out.
pub(crate) trait Output {
    /// Adds a record to the conversation with this sub-agent, or to the main one.
    fn add(&mut self, agent: Option<&About>, entry: Entry) -> Result<(), ImportError>;

    fn save_image(&mut self, content: &[u8]) -> Result<BlobId, ImportError>;

    fn has_image(&self, id: &BlobId, size: Option<u64>) -> bool;

    /// Width and height in pixels, if that can be known by now.
    fn size_of_image(&self, id: &BlobId) -> Option<(u32, u32)>;

    /// Saves the content of a file. `None` if it isn't there any more, or isn't what it was.
    fn copy_image(&mut self, file: &ImageFile<'_>) -> Result<Option<Copied>, ImportError>;
}

/// An image that an event only names.
pub(crate) struct ImageFile<'a> {
    /// Always the same for the same image of the same event.
    pub key: String,
    /// Where it could be. The first one counts.
    pub paths: Vec<PathBuf>,
    /// The name of its content, if the event knows it.
    pub blob: Option<&'a BlobId>,
    /// When the event happened.
    pub at: Timestamp,
    /// Models get it, too, so it has to be small enough for that.
    pub is_for_models: bool,
}

/// What has become of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Copied {
    pub blob: BlobId,
    pub media_type: String,
    #[serde(default)]
    pub size: Option<(u32, u32)>,
}

impl ImageFile<'_> {
    /// Looks for the file. Also returns its content.
    pub fn find(&self) -> Option<(Copied, Vec<u8>)> {
        let read = |path: &Path| read_small(path, pictures::LARGEST);
        let mut paths = self.paths.iter();
        let found = paths.find_map(|path| pictures::find(path, read))?;
        // An agent can use the same name again and again, so this may be a later image.
        let is_it = match self.blob {
            Some(blob) => *blob == blob_id(&found.content),
            None => found.modified.is_none_or(|it| !is_after(it, self.at)),
        };
        if !is_it {
            return None;
        }
        let found = match self.is_for_models {
            true => found.for_models()?,
            false => found,
        };
        let copied = Copied {
            blob: blob_id(&found.content),
            media_type: found.media_type.into(),
            size: Some(found.size),
        };
        Some((copied, found.content))
    }
}

/// Whether a file has changed after an event. Nobody knows that if the event has no time.
fn is_after(time: SystemTime, event: Timestamp) -> bool {
    /// Not every disk is exact to the second.
    const DOUBT: Duration = Duration::from_secs(3);
    let time = time.duration_since(SystemTime::UNIX_EPOCH);
    let event = Duration::from_millis(event.0);
    !event.is_zero() && time.is_ok_and(|time| time > event + DOUBT)
}

/// What comes with a message.
enum Attached {
    Text(String),
    Image {
        /// For the model.
        parts: Vec<Part>,
        /// For the user.
        shown: Value,
    },
}

/// Everything that matters of the events so far.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct State {
    /// How many events there were, including those that don't matter.
    pub events: u64,
    pub main: Talk,
    /// By the name that Copilot has given them.
    pub agents: BTreeMap<String, Talk>,
    pub totals: Totals,
    /// Images whose content isn't what their name says.
    renamed: BTreeMap<String, BlobId>,
    /// The first line that the user has written.
    pub first_words: Option<String>,
}

impl State {
    /// Fails if there's nothing in it yet that anyone would want to see.
    pub fn check_content(&self) -> Result<(), ImportError> {
        match self.main.turn.is_none() && self.totals.turns == 0 {
            true => Err(ImportError::Empty),
            false => Ok(()),
        }
    }

    /// The totals, if there are no more events.
    pub fn sum_up(&self) -> Totals {
        let talks = [&self.main].into_iter().chain(self.agents.values());
        let calls = talks.flat_map(|talk| talk.calls.values());
        let mut totals = self.totals.clone();
        totals.calls_without_result += calls.filter(|call| !call.has_ended).count() as u64;
        totals
    }
}

/// The conversation with one agent.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Talk {
    /// Only for sub-agents.
    pub about: Option<About>,
    model: Option<String>,
    effort: Option<String>,
    /// See [`Choice::long_context`]. Earlier versions didn't look at this.
    pub long_context: Option<bool>,
    /// What the last [`Record::ModelChosen`] said.
    chosen: Option<(String, Option<String>)>,
    pub turn: Option<Turn>,
    /// By Copilot's ID. The calls that haven't ended, and all of the last reply.
    calls: BTreeMap<String, Call>,
    /// What the next reply has used. That comes before the reply.
    usage: Option<message::Usage>,
    usage_of: Option<String>,
    /// When something last happened.
    pub changed: Timestamp,
}

/// A sub-agent.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct About {
    pub id: SessionId,
    pub title: String,
    /// The call that started it, and the sub-agent that has made it, if it wasn't the main one.
    pub call: Option<ExecutionId>,
    #[serde(default)]
    pub caller: Option<SessionId>,
    pub created: Timestamp,
    /// What it was told to do. Older versions of Copilot only have that in the call.
    #[serde(default)]
    task: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Turn {
    pub id: PromptId,
    pub started: Timestamp,
    changed: Timestamp,
    /// The last reply was the end, unless something else follows.
    is_done: bool,
    /// Something has ended it. But some of that isn't final.
    end: Option<TurnEnd>,
    /// Copilot was closed in the middle of it. It may go on when it's opened again.
    is_interrupted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Call {
    id: ExecutionId,
    tool: String,
    title: String,
    #[serde(default)]
    has_started: bool,
    has_ended: bool,
    /// What a sub-agent is told to do.
    #[serde(default)]
    task: Option<String>,
}

/// The records that a conversation needs at its end so that it's complete. If more events come,
/// they aren't true any more.
#[derive(Debug, Default)]
pub(crate) struct Ending {
    /// For the calls that have no result, and for the turn if it's unfinished.
    pub loose_ends: Vec<Entry>,
    pub turn: Option<(PromptId, Timestamp)>,
    /// The end of the turn.
    pub end: Option<Entry>,
}

pub(crate) struct Converter<'a> {
    pub state: State,
    names: Names,
    models: &'a Models,
    /// The session's folder.
    folder: String,
    /// The IDs of the events so far, but only since the last import.
    seen: HashSet<u64>,
    /// Which sub-agents have something new.
    pub changed: BTreeSet<String>,
}

impl<'a> Converter<'a> {
    pub fn new(state: State, session: &str, folder: &str, models: &'a Models) -> Self {
        Self {
            state,
            names: Names::new(session),
            models,
            folder: folder.to_owned(),
            seen: HashSet::new(),
            changed: BTreeSet::new(),
        }
    }

    /// The next line. `takes_repeated` says whether events count that only repeat others.
    pub fn read(
        &mut self,
        line: &[u8],
        takes_repeated: bool,
        output: &mut impl Output,
    ) -> Result<(), ImportError> {
        self.state.events += 1;
        event::surprises();
        let line = &*event::mend(line);
        if let Ok(event) = Event::read(line) {
            self.take(&event, takes_repeated, output)?;
        } else if let Ok(event) = Event::read(String::from_utf8_lossy(line).as_bytes()) {
            // It was only a broken character.
            self.take(&event, takes_repeated, output)?;
        } else {
            self.state.totals.unreadable += 1;
        }
        self.state.totals.surprises += event::surprises();
        Ok(())
    }

    /// The next line, which only has an image.
    pub fn skip_image(&mut self) {
        // Events without an ID are named after their number.
        self.state.events += 1;
    }

    /// The next line, which nobody can read.
    pub fn skip_broken(&mut self) {
        self.state.events += 1;
        self.state.totals.unreadable += 1;
    }

    fn take(
        &mut self,
        event: &Event<'_>,
        takes_repeated: bool,
        output: &mut impl Output,
    ) -> Result<(), ImportError> {
        if event.is_repeated && !takes_repeated {
            return Ok(());
        }
        let number = format!("#{}", self.state.events);
        let id = match &*event.id {
            "" => &number,
            id if !self.seen.insert(self.names.short(id)) => return Ok(()),
            id => id,
        };
        self.state.totals.events += 1;
        match &*event.kind {
            "session.binary_asset" => return self.take_asset(event, output),
            "subagent.started" => self.meet_agent(event),
            "session.start" | "session.resume" | "session.shutdown" => {
                // Whatever was running then didn't go on. Or it did, and then that follows.
                self.state.main.interrupt();
                for (agent, talk) in &mut self.state.agents {
                    if talk.interrupt() {
                        self.changed.insert(agent.clone());
                    }
                }
            }
            _ => {}
        }

        let agent = self.agent_of(event);
        if let Some(agent) = &agent {
            self.know_agent(agent, event.at);
        }
        let State {
            main,
            agents,
            totals,
            renamed,
            first_words,
            ..
        } = &mut self.state;
        let talk = match &agent {
            Some(agent) => agents.entry(agent.clone()).or_default(),
            None => main,
        };
        let mut speaker = Speaker {
            talk,
            at: event.at,
            id,
            names: &self.names,
            models: self.models,
            folder: &self.folder,
            totals,
            renamed,
            first_words,
            output,
            has_changed: false,
        };
        speaker.take(event)?;
        if let (true, Some(agent)) = (speaker.has_changed, agent) {
            self.changed.insert(agent);
        }
        Ok(())
    }

    /// The name of the sub-agent that this is about. Older versions only say which call has started
    /// it.
    fn agent_of(&self, event: &Event<'_>) -> Option<String> {
        #[derive(Default, Deserialize)]
        #[serde(rename_all = "camelCase", default)]
        struct Parent {
            parent_tool_call_id: Option<String>,
        }
        if let Some(agent) = &event.agent {
            return Some(agent.clone().into_owned());
        }
        match &*event.kind {
            "assistant.message" | "tool.execution_start" | "tool.execution_complete" => {
                // Looking for the name first is much faster than reading everything twice.
                let says_it = event.data.get().contains("\"parentToolCallId\"");
                says_it.then(|| event.data::<Parent>().parent_tool_call_id)?
            }
            "subagent.completed" | "subagent.failed" => {
                event.data::<event::SubagentStarted>().tool_call_id
            }
            _ => None,
        }
    }

    fn meet_agent(&mut self, event: &Event<'_>) {
        let started: event::SubagentStarted = event.data();
        let agent = event.agent.as_deref().map(str::to_owned);
        let Some(agent) = agent.or_else(|| started.tool_call_id.clone()) else {
            return;
        };
        let call = started.tool_call_id.and_then(|call| self.find_call(&call));
        let call = call.map(|(call, caller)| (call.id, call.task.clone(), caller));
        self.know_agent(&agent, event.at);
        let talk = self.state.agents.entry(agent).or_default();
        if let Some(about) = &mut talk.about {
            if let Some((call, task, caller)) = call {
                about.call = Some(call);
                about.caller = caller;
                about.task = task.or(about.task.take());
            }
            let names = [
                started.agent_description,
                started.agent_display_name,
                started.agent_name,
            ];
            let mut names = names.into_iter().flatten();
            if let Some(name) = names.find(|name| !name.trim().is_empty()) {
                about.title = name;
            }
        }
        talk.model = started.model.or(talk.model.take());
    }

    /// Every sub-agent gets a conversation, also if nothing says how it started.
    fn know_agent(&mut self, agent: &str, at: Timestamp) {
        let is_known = |talk: &Talk| talk.about.is_some();
        if self.state.agents.get(agent).is_some_and(is_known) {
            return;
        }
        let call = self.find_call(agent);
        let about = About {
            id: SessionId(self.names.id(at, "agent", agent)),
            title: words::AGENT.into(),
            call: call.map(|(call, _)| call.id),
            caller: call.and_then(|(_, caller)| caller),
            created: at,
            task: call.and_then(|(call, _)| call.task.clone()),
        };
        let talk = self.state.agents.entry(agent.to_owned()).or_default();
        talk.about = Some(about);
        self.state.totals.agents += 1;
    }

    /// The call, and the sub-agent that has made it.
    fn find_call(&self, call: &str) -> Option<(&Call, Option<SessionId>)> {
        let talks = [&self.state.main].into_iter();
        let mut talks = talks.chain(self.state.agents.values());
        talks.find_map(|talk| {
            let caller = talk.about.as_ref().map(|about| about.id);
            Some((talk.calls.get(call)?, caller))
        })
    }

    fn take_asset(
        &mut self,
        event: &Event<'_>,
        output: &mut impl Output,
    ) -> Result<(), ImportError> {
        let asset: event::BinaryAsset<'_> = event.data();
        let name = blob_of(&asset.asset_id);
        if let Some(blob) = &name
            && output.has_image(blob, asset.byte_length)
        {
            return Ok(());
        }
        let Ok(content) = BASE64.decode(asset.data.as_bytes()) else {
            // Whoever needs it finds out that it isn't there.
            return Ok(());
        };
        let blob = output.save_image(&content)?;
        if name.as_ref() != Some(&blob) {
            self.state.renamed.insert(asset.asset_id, blob);
        }
        Ok(())
    }

    /// How each conversation would end if there were no more events. `None` is the main one.
    pub fn ending(&self, agent: Option<&str>) -> Ending {
        let talk = match agent {
            Some(agent) => self.state.agents.get(agent),
            None => Some(&self.state.main),
        };
        talk.map(Talk::ending).unwrap_or_default()
    }

    /// The model that would answer next.
    pub fn model(&self) -> ModelChoice {
        self.state.main.choice(self.models)
    }

    /// The ID of a turn whose beginning isn't there. This is the first event that is.
    pub fn id_in_the_middle(&self, event: &Event<'_>) -> PromptId {
        PromptId(self.names.id(event.at, "middle", &event.id))
    }

    /// For someone who starts to read somewhere in the middle. If nothing has said so far which
    /// model was chosen, it's probably this one. And if it's the middle of a turn, this one stands
    /// for its beginning.
    pub fn start_in_the_middle(&mut self, model: Option<String>, turn: Option<Turn>) {
        let main = &mut self.state.main;
        main.model = main.model.take().or(model);
        main.turn = turn;
    }
}

impl Talk {
    fn choice(&self, models: &Models) -> ModelChoice {
        models.choose(&Choice {
            model: self.model.clone().unwrap_or_default(),
            effort: self.effort.clone(),
            long_context: self.long_context,
        })
    }

    /// Returns whether something was running.
    fn interrupt(&mut self) -> bool {
        let is_running = |turn: &&mut Turn| turn.end.is_none() && !turn.is_done;
        let turn = self.turn.as_mut().filter(is_running);
        turn.map(|turn| turn.is_interrupted = true).is_some()
    }

    fn ending(&self) -> Ending {
        let Some(turn) = &self.turn else {
            return Ending::default();
        };
        let end = turn.end(None);
        let note = turn.unfinished(&end);
        let is_at_work = note.is_some() && !turn.is_interrupted;
        let calls = self.calls.values().filter(|call| !call.has_ended);
        let calls = calls.map(|call| match is_at_work {
            true => no_result(call, turn.changed, CallEnd::Unfinished, words::RUNNING_CALL),
            false => lost(call, turn.changed, &end),
        });
        Ending {
            loose_ends: calls.chain(note).collect(),
            turn: Some((turn.id, turn.started)),
            end: Some(Entry {
                at: turn.changed,
                record: Record::TurnEnded { turn: turn.id, end },
            }),
        }
    }
}

impl Turn {
    pub fn new(id: PromptId, started: Timestamp) -> Self {
        Self {
            id,
            started,
            changed: started,
            is_done: false,
            end: None,
            is_interrupted: false,
        }
    }

    /// How it ended, now that the next one starts. `None` if there's no next one.
    fn end(&self, next: Option<Delivery>) -> TurnEnd {
        match (&self.end, next) {
            (Some(end), _) => end.clone(),
            (None, _) if self.is_done => TurnEnd::Completed,
            // Copilot doesn't say that the user steers if the agent only waited for an answer.
            (None, Some(_)) if !self.is_interrupted => TurnEnd::Steered,
            (None, _) => TurnEnd::Unfinished,
        }
    }

    /// Says why there's no more of it, if it ends like that.
    fn unfinished(&self, end: &TurnEnd) -> Option<Entry> {
        let text = match self.is_interrupted {
            true => words::INTERRUPTED,
            false => words::STILL_WORKING,
        };
        (*end == TurnEnd::Unfinished).then(|| Entry {
            at: self.changed,
            record: Record::Noted {
                prompt: None,
                message: note(text),
                why: NoteReason::Unfinished,
            },
        })
    }
}

/// The end of a call that never got a result.
fn lost(call: &Call, at: Timestamp, end: &TurnEnd) -> Entry {
    let (end, text) = match end {
        TurnEnd::Stopped => (CallEnd::Cancelled, words::STOPPED_CALL),
        _ => (CallEnd::Unknown, words::LOST_CALL),
    };
    no_result(call, at, end, text)
}

fn no_result(call: &Call, at: Timestamp, end: CallEnd, text: &str) -> Entry {
    Entry {
        at,
        record: Record::CallEnded(CallEnded {
            call: call.id,
            end,
            is_error: true,
            parts: vec![Part::Text(text.into())],
            details: Value::Null,
            pictures: Vec::new(),
            state: None,
            by: None,
            background: None,
            instructions: Vec::new(),
            left_out: LeftOut::default(),
        }),
    }
}

/// Copilot names an image after its hash, and so does Sepulkit.
fn blob_of(asset: &str) -> Option<BlobId> {
    let hash = asset.strip_prefix("sha256:")?;
    let is_hash = hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit());
    is_hash.then(|| BlobId(hash.to_ascii_lowercase()))
}

/// Who has written a message to the agent.
enum Sender {
    User,
    /// Another agent, an automation or the like. It has a name, if we know it.
    Other(String, Option<String>),
    /// Copilot itself, so that the agent goes on.
    Autopilot,
    /// Something for the model that the user never saw.
    Hidden,
}

impl Sender {
    fn of(message: &event::UserMessage) -> Self {
        let source = message.source.as_deref().unwrap_or("user");
        let kind = source.split('-').next().unwrap_or(source);
        let is_empty = message.content.trim().is_empty() && message.attachments.is_empty();
        match kind {
            "user" if message.is_from_other_session() => {
                Self::Other("agent".into(), message.sender_name())
            }
            "user" => Self::User,
            "autopilot" | "system" if is_empty => Self::Autopilot,
            "skill" | "memory" | "jit" => Self::Hidden,
            _ if is_empty => Self::Hidden,
            kind => Self::Other(kind.to_owned(), message.sender_name()),
        }
    }
}

/// Whether an event starts a new turn of the main conversation.
pub(crate) fn starts_turn(event: &Event<'_>) -> bool {
    event.kind == "user.message"
        && event.agent.is_none()
        && matches!(Sender::of(&event.data()), Sender::User | Sender::Other(..))
}

/// Everything that's needed to take an event of one agent.
struct Speaker<'a, O> {
    talk: &'a mut Talk,
    at: Timestamp,
    /// Of the event.
    id: &'a str,
    names: &'a Names,
    models: &'a Models,
    folder: &'a str,
    totals: &'a mut Totals,
    renamed: &'a mut BTreeMap<String, BlobId>,
    first_words: &'a mut Option<String>,
    output: &'a mut O,
    has_changed: bool,
}

impl<O: Output> Speaker<'_, O> {
    fn take(&mut self, event: &Event<'_>) -> Result<(), ImportError> {
        match &*event.kind {
            "session.start" | "session.resume" | "session.model_change" => {
                if let Some(choice) = Choice::of(event) {
                    self.talk.model = Some(choice.model);
                    self.talk.effort = choice.effort;
                    self.talk.long_context = choice.long_context;
                }
                Ok(())
            }
            "user.message" => self.take_message(event.data()),
            "assistant.message" => self.take_reply(event.data()),
            "tool.execution_start" => self.start_call(event.data()),
            "tool.execution_complete" => self.end_call(event.data()),
            "session.usage_record" => {
                let used = event.data::<event::UsageRecord>().usage;
                self.talk.usage = Some(usage(&used));
                self.talk.usage_of = used.api_call_id;
                Ok(())
            }
            "system.notification" => {
                let notification: event::Notification = event.data();
                self.note(&notification.content, NoteReason::Prompt)
            }
            // A sub-agent is only there once it has done something.
            "session.compaction_complete" | "session.context_cleared"
                if self.talk.about.is_some() && self.talk.turn.is_none() =>
            {
                Ok(())
            }
            "session.compaction_complete" => self.take_summary(event.data()),
            "session.context_cleared" => {
                let cleared: event::ContextCleared = event.data();
                let text = cleared.initial_message.unwrap_or_default();
                self.start_stretch(words::cleared(&text), message::Usage::default())
            }
            "session.error" => {
                let error: event::SessionError = event.data();
                self.stop_turn(TurnEnd::Failed(failure(error)));
                Ok(())
            }
            "abort" => {
                self.stop_turn(TurnEnd::Stopped);
                Ok(())
            }
            "subagent.failed" => {
                let failed: event::SubagentFailed = event.data();
                self.stop_turn(TurnEnd::Failed(Failure {
                    kind: FailureKind::Other,
                    message: failed.error,
                }));
                Ok(())
            }
            "subagent.configured" => {
                let configured: event::SubagentConfigured = event.data();
                if let Some(model) = configured.model.filter(|model| !model.is_empty()) {
                    self.talk.model = Some(model);
                    self.talk.effort = configured.reasoning_effort;
                }
                Ok(())
            }
            "subagent.completed" => {
                let completed: event::SubagentCompleted = event.data();
                self.stop_turn(match completed.cancelled {
                    Some(true) => TurnEnd::Stopped,
                    _ => TurnEnd::Completed,
                });
                Ok(())
            }
            "session.shutdown" | "subagent.started" => Ok(()),
            kind => {
                let count = self.totals.left_out.entry(kind.to_owned()).or_default();
                *count += 1;
                Ok(())
            }
        }
    }

    fn add(&mut self, at: Timestamp, record: Record) -> Result<(), ImportError> {
        self.has_changed = true;
        self.output
            .add(self.talk.about.as_ref(), Entry { at, record })
    }

    /// Something has happened in the open turn, so it would end in another way now.
    fn touch(&mut self) {
        self.has_changed = true;
        let at = self.at;
        self.talk.changed = self.talk.changed.max(at);
        if let Some(turn) = &mut self.talk.turn {
            turn.changed = turn.changed.max(at);
        }
    }

    // Turns.

    fn take_message(&mut self, message: event::UserMessage) -> Result<(), ImportError> {
        let (author, mut extra) = match Sender::of(&message) {
            Sender::User => (Author::User, Value::Null),
            Sender::Other(kind, name) => (Author::User, from(&kind, name.as_deref())),
            Sender::Autopilot => return self.note(words::GO_ON, NoteReason::CutOff),
            Sender::Hidden => {
                *self
                    .totals
                    .left_out
                    .entry(words::HIDDEN.into())
                    .or_default() += 1;
                return Ok(());
            }
        };
        let mut parts = Vec::new();
        let text = words::without_tags(&message.content);
        if !text.trim().is_empty() {
            parts.push(Part::Text(text.into()));
            if self.talk.about.is_none() && self.first_words.is_none() {
                let mut lines = text.lines().map(str::trim);
                *self.first_words = lines.find(|line| !line.is_empty()).map(str::to_owned);
            }
        }
        let (mut images, mut shown) = (Vec::new(), Vec::new());
        for attachment in message.attachments {
            match self.attachment(attachment, shown.len())? {
                Attached::Text(text) => parts.push(Part::Text(text)),
                Attached::Image {
                    parts,
                    shown: image,
                } => {
                    images.extend(parts);
                    shown.push(image);
                }
            }
        }
        if !shown.is_empty() {
            // Then the user only sees the first part, and the images instead of the others. That's how
            // the host saves its own prompts, see `prompts.rs` there.
            parts = vec![Part::Text(texts(&parts))];
            parts.extend(images);
            extra["message"] = json!({ "attachments": shown });
        }
        if parts.is_empty() {
            parts.push(Part::Text(words::EMPTY.into()));
        }
        let delivery = match message.delivery.as_deref() {
            Some("steering") => Delivery::Steer,
            _ => Delivery::Queue,
        };
        self.start_turn(UserMessage { author, parts }, delivery, extra)
    }

    fn start_turn(
        &mut self,
        message: UserMessage,
        delivery: Delivery,
        extra: Value,
    ) -> Result<(), ImportError> {
        self.end_turn(delivery)?;
        self.say_model()?;
        if let Some(about) = &mut self.talk.about {
            about.task = None;
        }
        self.totals.turns += 1;
        let id = PromptId(self.names.id(self.at, "turn", self.id));
        self.add(
            self.at,
            Record::PromptAccepted(Prompt {
                id,
                message: message.clone(),
                delivery,
                model: None,
                extra: extra.clone(),
                work: None,
                from_agent: false,
                by: None,
                ended: None,
                silent: None,
                missing: None,
            }),
        )?;
        self.add(
            self.at,
            Record::TurnStarted {
                turn: id,
                message,
                model: self.talk.model.clone().unwrap_or_default(),
                effort: self.talk.effort.clone(),
                extra,
                work: None,
            },
        )?;
        self.talk.turn = Some(Turn::new(id, self.at));
        self.touch();
        Ok(())
    }

    /// Every conversation starts with this, and it's said again when it changes.
    fn say_model(&mut self) -> Result<(), ImportError> {
        let model = self.talk.model.clone().unwrap_or_default();
        let choice = (model, self.talk.effort.clone());
        if self.talk.chosen.as_ref() == Some(&choice) {
            return Ok(());
        }
        self.talk.chosen = Some(choice);
        let model = self.talk.choice(self.models);
        self.add(self.at, Record::ModelChosen(model))
    }

    fn end_turn(&mut self, next: Delivery) -> Result<(), ImportError> {
        let Some(turn) = self.talk.turn.take() else {
            return Ok(());
        };
        let end = turn.end(Some(next));
        for call in std::mem::take(&mut self.talk.calls).into_values() {
            if !call.has_ended {
                self.lose_call(&call, turn.changed, &end)?;
            }
        }
        if let Some(Entry { at, record }) = turn.unfinished(&end) {
            self.add(at, record)?;
        }
        self.add(turn.changed, Record::TurnEnded { turn: turn.id, end })
    }

    fn lose_call(&mut self, call: &Call, at: Timestamp, end: &TurnEnd) -> Result<(), ImportError> {
        self.totals.calls_without_result += 1;
        let Entry { at, record } = lost(call, at, end);
        self.add(at, record)
    }

    /// Something has ended the turn, usually before the agent was done.
    fn stop_turn(&mut self, end: TurnEnd) {
        self.touch();
        self.has_changed = true;
        if let Some(turn) = &mut self.talk.turn {
            turn.end = Some(end);
        }
    }

    /// Makes sure that there's an open turn for what the agent does now. If there's none, a new one
    /// starts with this text.
    fn need_turn(&mut self, text: &str) -> Result<(), ImportError> {
        let Some(turn) = &mut self.talk.turn else {
            let task = self.talk.about.as_mut().and_then(|about| about.task.take());
            let (message, extra) = match task {
                Some(task) => {
                    let parts = vec![Part::Text(task)];
                    let author = Author::User;
                    (UserMessage { author, parts }, from("agent", None))
                }
                None => (note(text), Value::Null),
            };
            return self.start_turn(message, Delivery::Queue, extra);
        };
        turn.is_interrupted = false;
        match turn.end.clone() {
            None => Ok(()),
            // It went on in spite of that.
            Some(end @ TurnEnd::Failed(_)) => {
                turn.end = None;
                let (turn, at) = (turn.id, turn.changed);
                self.add(at, Record::TurnEnded { turn, end })?;
                self.add(self.at, Record::TurnResumed { turn, by: None })
            }
            Some(_) => self.start_turn(note(text), Delivery::Queue, Value::Null),
        }
    }

    /// Something that the model was told, but not by the user.
    fn note(&mut self, text: &str, why: NoteReason) -> Result<(), ImportError> {
        let text = words::without_tags(text);
        let turns = self.totals.turns;
        self.need_turn(text)?;
        if self.totals.turns > turns {
            return Ok(());
        }
        let message = note(text);
        self.totals.notes += 1;
        self.touch();
        let prompt = None;
        self.add(
            self.at,
            Record::Noted {
                prompt,
                message,
                why,
            },
        )
    }

    fn take_summary(&mut self, compaction: event::Compaction) -> Result<(), ImportError> {
        let summary = compaction.summary_content.unwrap_or_default();
        if compaction.success == Some(false) || summary.trim().is_empty() {
            return Ok(());
        }
        self.totals.summaries += 1;
        self.start_stretch(summary, usage(&compaction.compaction_tokens_used))
    }

    fn start_stretch(&mut self, text: String, used: message::Usage) -> Result<(), ImportError> {
        self.touch();
        let model = self.talk.choice(self.models);
        let stretch = Stretch::summarised_elsewhere(text, used, model);
        self.add(self.at, Record::StretchStarted(Box::new(stretch)))
    }

    // Replies and calls.

    fn take_reply(&mut self, said: event::AssistantMessage) -> Result<(), ImportError> {
        let is_done = said.tool_requests.is_empty();
        let mut parts = Vec::new();
        if let Some(thinking) = said.reasoning_text.filter(|it| !it.trim().is_empty()) {
            parts.push(AssistantPart::Thinking(thinking));
        }
        if !said.content.trim().is_empty() {
            parts.push(AssistantPart::Text(said.content.clone()));
        }
        let mut calls = Vec::new();
        let mut last_words = None;
        for request in said.tool_requests {
            let arguments = request.arguments.value();
            if request.name == DONE {
                let summary = arguments["summary"].as_str().unwrap_or_default().trim();
                let is_new = !summary.is_empty() && !said.content.contains(summary);
                last_words = is_new.then(|| summary.to_owned());
            }
            if request.name == PUBLISH {
                // It's for the user, like everything else that the agent says.
                let message = arguments["message"].as_str().unwrap_or_default().trim();
                if !message.is_empty() && !said.content.contains(message) {
                    parts.push(AssistantPart::Text(message.to_owned()));
                }
            }
            let hint = request.intention_summary.or(request.tool_title);
            let title = describe(&request.name, &arguments, hint.as_deref(), self.folder);
            let name = format!("{} {} {}", self.id, calls.len(), request.tool_call_id);
            calls.push((
                request.tool_call_id.clone(),
                Call {
                    id: ExecutionId(self.names.id(self.at, "call", &name)),
                    tool: request.name.clone(),
                    title,
                    has_started: false,
                    has_ended: false,
                    task: arguments["prompt"].as_str().map(str::to_owned),
                },
            ));
            parts.push(AssistantPart::ToolCall(ToolCall {
                id: request.tool_call_id,
                name: request.name,
                arguments: request.arguments.text().to_owned(),
            }));
        }
        let ends_task = calls.iter().any(|(_, call)| call.tool == DONE);
        parts.extend(last_words.map(AssistantPart::Text));

        self.talk.model = said.model.clone().or(self.talk.model.take());
        if parts.is_empty() {
            // Only encrypted thinking. What it has used counts for the next part of the reply.
            self.totals.empty_replies += 1;
            if let Some(turn) = &mut self.talk.turn {
                turn.is_done = is_done;
            }
            self.touch();
            return Ok(());
        }
        self.need_turn(words::WENT_ON)?;
        self.touch();
        self.totals.replies += 1;
        self.totals.calls += calls.len() as u64;
        let other_call = |of: &String| said.api_call_id.as_ref().is_some_and(|id| id != of);
        let is_others = self.talk.usage_of.as_ref().is_some_and(other_call);
        let used = self.talk.usage.take().filter(|_| !is_others);
        let used = used.or_else(|| {
            Some(message::Usage {
                output: said.output_tokens?.0,
                ..message::Usage::default()
            })
        });
        let reply = AssistantMessage {
            model: self.talk.model.clone().unwrap_or_default(),
            parts,
            native: None,
            stop: match is_done {
                true => StopReason::EndTurn,
                false => StopReason::ToolCalls,
            },
            usage: used,
        };
        let mut pictures = Pictures::new();
        for (index, text) in texts_of(&reply) {
            let named = self.pictures_in(index, &text)?;
            if !named.is_empty() {
                pictures.insert(index, named);
            }
        }
        self.add(
            self.at,
            Record::Replied {
                request: RequestId(self.names.id(self.at, "reply", self.id)),
                reply,
                calls: calls.iter().map(|(_, call)| call.id).collect(),
                thinking: BTreeMap::new(),
                pictures,
            },
        )?;
        if let Some(turn) = &mut self.talk.turn {
            turn.is_done = is_done || ends_task;
        }
        self.talk.calls.retain(|_, call| !call.has_ended);
        for (id, call) in calls {
            // Some servers number their calls anew in every reply.
            if let Some(before) = self.talk.calls.insert(id, call) {
                self.lose_call(&before, self.at, &TurnEnd::Completed)?;
            }
        }
        Ok(())
    }

    fn start_call(&mut self, start: event::ToolStart) -> Result<(), ImportError> {
        let is_known = |call: &Call| !call.has_ended;
        let id = &start.tool_call_id;
        if !self.talk.calls.get(id).is_some_and(is_known) {
            // Nobody has asked for it. Maybe the user has started it, or the reply is missing.
            let request = event::ToolRequest {
                tool_call_id: start.tool_call_id.clone(),
                name: start.tool_name.clone(),
                arguments: start.arguments.clone(),
                tool_title: start.tool_title.clone(),
                intention_summary: None,
            };
            let usage = (self.talk.usage.take(), self.talk.usage_of.take());
            let is_done = self.talk.turn.as_ref().is_some_and(|turn| turn.is_done);
            self.take_reply(event::AssistantMessage {
                tool_requests: vec![request],
                ..event::AssistantMessage::default()
            })?;
            (self.talk.usage, self.talk.usage_of) = usage;
            if let Some(turn) = &mut self.talk.turn {
                turn.is_done = is_done;
            }
        }
        self.need_turn(words::WENT_ON)?;
        self.touch();
        self.note_start(&start.tool_call_id, start.read_only)
    }

    fn note_start(&mut self, id: &str, read_only: Option<bool>) -> Result<(), ImportError> {
        let Some(call) = self.talk.calls.get_mut(id) else {
            return Ok(());
        };
        call.has_started = true;
        let record = Record::CallStarted {
            call: call.id,
            title: call.title.clone(),
            read_only: read_only.unwrap_or_else(|| is_read_only(&call.tool)),
        };
        self.add(self.at, record)
    }

    fn end_call(&mut self, complete: event::ToolComplete) -> Result<(), ImportError> {
        self.touch();
        let call = self.talk.calls.get_mut(&complete.tool_call_id);
        let Some(call) = call.filter(|call| !call.has_ended) else {
            self.totals.late_results += 1;
            return Ok(());
        };
        call.has_ended = true;
        let has_started = call.has_started;
        let (id, tool) = (call.id, call.tool.clone());

        if !has_started {
            // Some versions don't say so.
            self.note_start(&complete.tool_call_id, None)?;
        }

        let is_error = complete.success == Some(false) || complete.error.is_some();
        let mut parts = Vec::new();
        let mut pictures = Vec::new();
        let mut details = serde_json::Map::new();
        if let Some(run) = &complete.shell_execution
            && let Some(code) = run.exit_code
        {
            details.insert("exit_code".into(), code.into());
        }
        if let Some(result) = complete.result {
            // Otherwise, it would be there twice.
            if result.binary_results_for_llm.is_empty() {
                pictures = self.pictures(&tool, &result.content, &result.structured_content)?;
            }
            if !result.content.is_empty() {
                parts.push(Part::Text(result.content));
            }
            for binary in result.binary_results_for_llm {
                parts.push(self.binary(binary)?);
            }
            let is_diff = |text: &String| crate::calls::is_diff(&tool, text);
            if let Some(diff) = result.detailed_content.filter(is_diff) {
                details.insert("diff".into(), diff.into());
            }
        }
        let code = complete.error.as_ref().and_then(|it| it.code.clone());
        let end = match code.as_deref() {
            Some("denied") => CallEnd::Denied,
            Some("interrupted") => CallEnd::Unknown,
            _ => CallEnd::Finished,
        };
        let problem = complete.error.map(|error| error.message);
        let problem = problem.filter(|text| !text.trim().is_empty());
        parts.extend(problem.map(Part::Text));
        if parts.is_empty() {
            parts.push(Part::Text(words::NO_OUTPUT.into()));
        }
        let details = match details.is_empty() {
            true => Value::Null,
            false => details.into(),
        };
        self.add(
            self.at,
            Record::CallEnded(CallEnded {
                call: id,
                end,
                is_error,
                parts,
                details,
                pictures,
                state: None,
                by: None,
                background: None,
                instructions: Vec::new(),
                left_out: LeftOut::default(),
            }),
        )
    }

    // Images and other attachments.

    /// The images that a tool has shown to the user.
    fn pictures(
        &mut self,
        tool: &str,
        text: &str,
        structured: &event::Json,
    ) -> Result<Vec<Picture>, ImportError> {
        let mut pictures = Vec::new();
        for (number, image) in published::images(tool, text, structured)
            .into_iter()
            .enumerate()
        {
            let copied = self.output.copy_image(&ImageFile {
                key: format!("{} {number}", self.id),
                paths: vec![image.path.into()],
                blob: image.blob.as_ref(),
                at: self.at,
                is_for_models: false,
            })?;
            // For every other tool, it's only a guess that there is one.
            if copied.is_none() && tool != PUBLISH {
                continue;
            }
            self.count_image(copied.is_some());
            let (blob, media_type, size) = match copied {
                Some(copied) => (Some(copied.blob), copied.media_type, copied.size),
                None => (None, String::new(), None),
            };
            pictures.push(Picture {
                name: image.name,
                blob,
                media_type,
                size,
                millis: None,
            });
        }
        Ok(pictures)
    }

    /// Those that a reply names. `index` is the number of the text in it.
    fn pictures_in(&mut self, index: u32, text: &str) -> Result<Vec<InText>, ImportError> {
        let mut finder = pictures::Finder::default();
        let mut found = finder.add(text);
        found.push((text.len(), finder.finish()));
        let found = found.into_iter();
        let found = found.flat_map(|(at, images)| images.into_iter().map(move |it| (at, it)));
        let mut named = Vec::new();
        for (number, (at, image)) in found.enumerate() {
            let paths = image.places(Path::new(self.folder));
            if paths.is_empty() {
                continue;
            }
            let copied = self.output.copy_image(&ImageFile {
                key: format!("{} {index}.{number}", self.id),
                paths,
                blob: None,
                at: self.at,
                is_for_models: false,
            })?;
            let (blob, media_type, size) = match copied {
                Some(copied) => {
                    self.count_image(true);
                    (Some(copied.blob), copied.media_type, copied.size)
                }
                // Maybe it never was there, so nobody counts it.
                None if image.is_image() => (None, String::new(), None),
                None => continue,
            };
            named.push(InText {
                at,
                picture: Picture {
                    name: image.name(),
                    blob,
                    media_type,
                    size,
                    millis: None,
                },
                address: image.address,
            });
        }
        Ok(named)
    }

    fn count_image(&mut self, is_there: bool) {
        match is_there {
            true => self.totals.images += 1,
            false => self.totals.images_missing += 1,
        }
    }

    /// `number` says how many images of this message came before it.
    fn attachment(
        &mut self,
        attachment: event::Attachment,
        number: usize,
    ) -> Result<Attached, ImportError> {
        let path = attachment.path.or(attachment.file_path);
        let is_type = |media_type: &String| media_type.starts_with("image/");
        let media_type = attachment.mime_type.filter(is_type);
        let has_content = attachment.asset_id.is_some() || attachment.data.is_some();
        // For some, only the name says what they are.
        let named = path.as_deref().filter(|path| pictures::is_image(path));
        let is_file = attachment.r#type == "file" && (named.is_some() || media_type.is_some());
        if !(media_type.is_some() && has_content || is_file) {
            let name = path.or(attachment.title).or(attachment.display_name);
            let name = name.unwrap_or(attachment.r#type);
            let text =
                words::attached(&name, attachment.url.as_deref(), attachment.text.as_deref());
            return Ok(Attached::Text(text));
        }

        let name = attachment.display_name.or(attachment.title);
        let name = name.filter(|name| !name.trim().is_empty());
        let name = name.or_else(|| path.as_deref().map(published::file_name));
        let name = name.unwrap_or_else(|| words::IMAGE.into());
        let mut parts = Vec::new();
        let (image, size) = if has_content {
            let binary = event::Binary {
                r#type: "image".into(),
                mime_type: media_type.unwrap_or_default(),
                asset_id: attachment.asset_id,
                byte_length: attachment.byte_length,
                data: attachment.data,
                description: None,
            };
            let part = self.binary(binary)?;
            let size = match &part {
                Part::Image { blob, .. } => self.output.size_of_image(blob),
                Part::Text(_) | Part::File { .. } => None,
            };
            (part, size)
        } else {
            let path = path.unwrap_or_default();
            let copied = self.output.copy_image(&ImageFile {
                key: format!("{} {number}", self.id),
                paths: vec![(&path).into()],
                blob: None,
                at: self.at,
                is_for_models: true,
            })?;
            self.count_image(copied.is_some());
            // The agent may still need the file itself.
            parts.push(Part::Text(words::attached(&path, None, None)));
            match copied {
                Some(Copied {
                    blob,
                    media_type,
                    size,
                }) => (Part::Image { blob, media_type }, size),
                None => (Part::Text(words::MISSING_IMAGE.into()), None),
            }
        };
        let shown = shown(&name, &image, size);
        parts.push(image);
        Ok(Attached::Image { parts, shown })
    }

    fn binary(&mut self, binary: event::Binary) -> Result<Part, ImportError> {
        if binary.r#type != "image" && !binary.mime_type.starts_with("image/") {
            return Ok(Part::Text(words::other_file(&binary.mime_type)));
        }
        let blob = if let Some(asset) = &binary.asset_id {
            let blob = self.renamed.get(asset).cloned().or_else(|| blob_of(asset));
            blob.filter(|blob| self.output.has_image(blob, binary.byte_length))
        } else if let Some(content) = &binary.data {
            match BASE64.decode(content) {
                Ok(content) if !content.is_empty() => Some(self.output.save_image(&content)?),
                _ => None,
            }
        } else {
            None
        };
        let Some(blob) = blob else {
            self.totals.images_missing += 1;
            return Ok(Part::Text(words::MISSING_IMAGE.into()));
        };
        self.totals.images += 1;
        Ok(Part::Image {
            blob,
            media_type: binary.mime_type,
        })
    }
}

/// An image of a message for the user, as the host saves those of its own prompts. If it's missing,
/// clients find that out when they want to read it.
fn shown(name: &str, image: &Part, size: Option<(u32, u32)>) -> Value {
    let (address, media_type) = match image {
        Part::Image { blob, media_type } => (format!("blob/{blob}"), media_type.as_str()),
        // Of any kind.
        Part::Text(_) | Part::File { .. } => ("missing".to_owned(), "image/*"),
    };
    let mut shown = json!({
        "type": "resource",
        "label": name,
        "uri": format!("x-sepulkit-content:/{address}"),
        "contentType": media_type,
        "displayKind": "image",
    });
    if let Some((width, height)) = size {
        shown["_meta"] = json!({ "sepulkit": { "width": width, "height": height } });
    }
    shown
}

fn texts(parts: &[Part]) -> String {
    let texts = parts.iter().filter_map(|part| match part {
        Part::Text(text) => Some(text.as_str()),
        Part::Image { .. } | Part::File { .. } => None,
    });
    texts.collect::<Vec<_>>().join("\n")
}

/// For [`Prompt::extra`]: who has written it.
fn from(kind: &str, name: Option<&str>) -> Value {
    json!({ "from": { "kind": kind, "name": name } })
}

fn note(text: &str) -> UserMessage {
    UserMessage {
        author: Author::Sepulkit,
        parts: vec![Part::Text(text.into())],
    }
}

fn usage(used: &event::Usage) -> message::Usage {
    let cost = used.copilot_usage.total_nano_aiu;
    message::Usage {
        input: used.input_tokens.0,
        cache_read: used.cache_read_tokens.0,
        cache_write: used.cache_write_tokens.0,
        output: used.output_tokens.0,
        cost: cost.map(|nanos| Cost {
            nanos: nanos.0,
            unit: CostUnit::CopilotAiCredit,
            is_estimate: false,
        }),
    }
}

fn failure(error: event::SessionError) -> Failure {
    let kind = match (error.status_code, error.error_type.as_deref()) {
        (Some(401 | 403), _) | (_, Some("authentication" | "authorization")) => {
            FailureKind::SignInNeeded
        }
        (Some(429), _) | (_, Some("rate_limit" | "quota")) => FailureKind::RateLimited,
        (Some(413), _) => FailureKind::TooManyBytes,
        (_, Some("context_limit")) => FailureKind::InputTooLong,
        (Some(408), _) => FailureKind::Connection,
        (Some(500..), _) => FailureKind::Unavailable,
        _ => FailureKind::Other,
    };
    Failure {
        kind,
        message: error.message,
    }
}
