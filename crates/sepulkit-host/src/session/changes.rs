//! What has come of each turn: what has changed, and what was checked since. `sepulkit-changes` finds that out, and this
//! brings it together with the agent.
//!
//! People see one line about it at the end of a turn. So the last reply of the model is held back for a moment, until
//! somebody has looked at the files once more. If that takes longer, the turn ends all the same. Then the line says that
//! somebody is still looking, and the rest is saved as soon as it's there.

use std::{
    sync::{
        Arc,
        mpsc::{self, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

use ahp_types::{errors::ahp_error_codes as ahp, state::ContentRef};
use sepulkit_changes::{
    report::Report,
    rules::Gap,
    watch::{self, Around, Call, Found, Left, UntilNow, Watcher},
    words::{self, Surroundings},
};
use sepulkit_core::{
    agent::{Agent, Changed, Delivery, Input, TurnEnd, Work},
    id::{ExecutionId, PromptId, SessionId},
    message::{AssistantPart, Author, UserMessage},
    model::ReplyEvent,
    time::Timestamp,
};
use sepulkit_link::changes::{self, Summary, Tone, WholeSession};
use sepulkit_store::{AllChanged, Reader, StoreError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Job, open::Open};
use crate::{
    content::{Content, Talk},
    host::Host,
    names, prompts,
    rpc::Fault,
    sessions::Inbox,
};

/// So long the end of a turn waits at most.
const LONGEST_HOLD: Duration = Duration::from_millis(500);

/// So long somebody waits at most who wants to read a list. A watcher gives up before that.
const LONGEST_WAIT: Duration = Duration::from_secs(180);

/// So many bytes of differences are in a list. All others have an address.
const MOST_IN_LIST: usize = 150_000;

pub struct Changes {
    pub watcher: Watcher,
    /// The first turn since the last prompt, as clients call it.
    first: Option<(PromptId, String)>,
    /// The next turn goes on with what this one has begun.
    was_steered: bool,
    /// What has come of the turn that's about to end.
    found: Option<Found>,
    /// What the agent hears as soon as that's there, or at this time.
    held: Option<(Input, Instant)>,
    /// This turn has ended before anybody knew what had come of it.
    unsaid: Option<PromptId>,
    /// What's on its way to the disk about this turn, and whether somebody may go on with it.
    unsaved: Option<(PromptId, bool)>,
    /// Those who want to know it as well.
    waiting: Vec<mpsc::Sender<()>>,
}

impl Changes {
    pub fn new(host: &Host, id: SessionId, reports: Inbox) -> Self {
        let (looks, work) = (host.looks.clone(), host.work.clone());
        let watcher = Watcher::new(Around {
            git: host.git.clone(),
            elsewhere: Arc::new(move |job| drop(looks.spawn_blocking_on(job, &work))),
            log: host.store.looks_path(id),
            scratch: host.store.scratch_path(id),
            others: host.others.clone(),
            hidden: host.hidden.clone(),
            tell: Arc::new(move |found| _ = reports.send(Job::Found(found))),
        });
        Self {
            watcher,
            first: None,
            was_steered: false,
            found: None,
            held: None,
            unsaid: None,
            unsaved: None,
            waiting: Vec::new(),
        }
    }

    /// `turn` is how clients call it.
    fn turn_starts(&mut self, turn: watch::Turn, name: String) {
        if !turn.goes_on || self.first.is_none() {
            self.first = Some((turn.id, name));
        }
        self.found = None;
        self.watcher.turn_begins(turn);
    }

    /// For a call that's about to run.
    pub fn call(&mut self, work: &Work, session: &str) -> Option<Call> {
        let call = self.watcher.call(work, session)?;
        // Whatever somebody has found before this is old now.
        self.found = None;
        Some(call)
    }

    /// Keeps what the agent should only hear when everything about its turn is known. Returns all others.
    fn hold(&mut self, agent: &Agent, input: Input) -> Option<Input> {
        let Some(turn) = agent.turn().filter(|_| is_last_word(&input)) else {
            return Some(input);
        };
        let mut waiting = agent.waiting().iter();
        // Somebody has something new to say, so nobody should wait for anything else.
        let is_steered = waiting.any(|prompt| prompt.delivery == Delivery::Steer);
        if is_steered || self.found.is_some() || !self.watcher.has_activity() {
            return Some(input);
        }
        self.watcher.finish(turn);
        self.held = Some((input, Instant::now() + LONGEST_HOLD));
        None
    }

    /// What the agent hears about its turn right before its end. See
    /// [`Step::say_at_end`](sepulkit_core::agent::Step::say_at_end).
    pub fn at_end(&mut self, turn: PromptId, end: &TurnEnd) -> Option<Changed> {
        self.was_steered = *end == TurnEnd::Steered;
        if self.was_steered {
            // The next turn says it for both.
            return None;
        }
        let (from, name) = self.first.clone().filter(|(id, _)| *id != turn).unzip();
        let without_list = |shown: Shown| Changed {
            turn,
            from,
            extra: json!(Shown {
                from: name,
                ..shown
            }),
            is_late: false,
            all: "".into(),
        };
        self.unsaved = Some((turn, matches!(end, TurnEnd::Failed(_))));
        if !self.watcher.has_activity() {
            // Nobody has to see that, but the list of the session doesn't have to say that this turn is missing.
            return Some(without_list(Shown {
                title: nothing().title,
                is_silent: true,
                ..Shown::default()
            }));
        }
        if let Some(found) = self.found.take_if(|found| found.turn == turn) {
            return Some(self.as_record(found, false));
        }
        self.watcher.finish(turn);
        self.unsaid = Some(turn);
        Some(without_list(Shown {
            title: "Looking at what has changed".into(),
            is_looking: true,
            ..Shown::default()
        }))
    }

    fn as_record(&self, found: Found, is_late: bool) -> Changed {
        let first = self.first.as_ref();
        let from = found.from.map(|from| match first {
            Some((id, name)) if *id == from => name.clone(),
            _ => from.to_string(),
        });
        let says_nothing = found.line.is_none();
        let line = found.line.unwrap_or_else(nothing);
        Changed {
            turn: found.turn,
            from: found.from,
            extra: json!(Shown {
                title: line.title,
                note: line.note,
                has_failed: line.has_failed,
                from,
                is_looking: false,
                is_silent: says_nothing && !is_late,
                is_empty: says_nothing && is_late,
                times_undone: 0,
            }),
            is_late,
            all: found.report,
        }
    }

    /// When [`Open::look_at_changes`] has something to do.
    pub fn next_time(&self) -> Option<Instant> {
        let held = self.held.as_ref().map(|(_, until)| *until);
        held.into_iter().chain(self.watcher.next_time()).min()
    }

    /// Everything is on the disk that the agent has said until now.
    pub fn is_saved(&mut self) {
        if let Some((turn, may_go_on)) =
            self.unsaved.take_if(|(turn, _)| Some(*turn) != self.unsaid)
        {
            self.watcher.is_saved(turn, may_go_on);
        }
    }

    /// Whether nobody would miss anything if the session was closed.
    pub fn is_idle(&self) -> bool {
        self.held.is_none() && self.unsaid.is_none()
    }

    pub fn close(&self) {
        self.watcher.close();
    }
}

/// Whether a turn mostly ends with this.
fn is_last_word(input: &Input) -> bool {
    let Input::Reply {
        event: ReplyEvent::Finished(reply),
        ..
    } = input
    else {
        return false;
    };
    let mut parts = reply.parts.iter();
    !parts.any(|part| matches!(part, AssistantPart::ToolCall(_)))
}

impl Open {
    /// The last host may have been in the middle of something. `alive` is what still runs in the background.
    pub fn go_on_watching(&mut self, alive: &[ExecutionId]) {
        let has_log = self.host.store.looks_path(self.id).exists();
        let turn = self.agent.agent().turn();
        if turn.is_none() && !has_log {
            return;
        }
        let last = self
            .chat
            .turns
            .last()
            .map(|turn| names::prompt_id(&turn.id));
        let unsaid = last.filter(|_| turn.is_none()).filter(|turn| {
            let changed = self.host.store.read(self.id);
            let changed = changed.and_then(|reader| reader.changed(*turn));
            changed.is_ok_and(|changed| changed.is_some_and(|it| Shown::of(&it).is_looking))
        });
        self.changes.unsaid = unsaid;
        self.changes.unsaved = unsaid.map(|turn| (turn, false));
        self.changes.watcher.go_on(Left {
            alive: alive.to_vec(),
            turn: turn.map(|id| watch::Turn {
                id,
                at: super::now(),
                folder: self.agent.info().folder.clone(),
                is_chat: self.is_chat(),
                goes_on: true,
            }),
            unsaid,
            may_go_on: self.agent.agent().failed().is_some(),
        });
    }

    /// `message` is what it starts with. `None` if it goes on after a failure.
    pub fn watch_turn(
        &mut self,
        id: PromptId,
        at: Timestamp,
        message: Option<&UserMessage>,
        extra: &Value,
    ) {
        // Something in the background has woken it up, or Sepulkit itself has something to say about it.
        let is_woken = message.is_none_or(|message| message.author == Author::Sepulkit);
        let turn = watch::Turn {
            id,
            at,
            folder: self.agent.info().folder.clone(),
            is_chat: self.is_chat(),
            goes_on: is_woken || self.changes.was_steered,
        };
        let name = prompts::name(id, extra);
        self.changes.turn_starts(turn, name);
    }

    /// See [`Changes::hold`].
    pub fn hold(&mut self, input: Input) -> Option<Input> {
        self.changes.hold(self.agent.agent(), input)
    }

    /// The agent hears what was held back, before anything else.
    pub fn let_through(&mut self) {
        if let Some((input, _)) = self.changes.held.take() {
            let by = self.by.take();
            self.report_now(input);
            self.by = by;
        }
    }

    pub fn look_at_changes(&mut self) {
        self.changes.watcher.on_time();
        let now = Instant::now();
        if self
            .changes
            .held
            .as_ref()
            .is_some_and(|(_, until)| *until <= now)
        {
            self.let_through();
        }
    }

    /// From the watcher.
    pub fn take_found(&mut self, found: Found) {
        if self.changes.unsaid != Some(found.turn) {
            self.changes.found = Some(found);
            self.let_through();
            return;
        }
        self.changes.unsaid = None;
        let changed = self.changes.as_record(found, true);
        // With any input, the agent also begins what's due by now.
        self.report_now(Input::Changed(Box::new(changed)));
        // If it can't be saved at the moment, they have to do without.
        for waiting in self.changes.waiting.drain(..) {
            let _ = waiting.send(());
        }
    }

    /// Answers as soon as everything is saved that there is to know about this turn.
    pub fn wait_for_changes(&mut self, turn: PromptId, answer: mpsc::Sender<()>) {
        match self.changes.unsaid == Some(turn) {
            true => self.changes.waiting.push(answer),
            false => _ = answer.send(()),
        }
    }
}

/// What's shown of a [`Changed`] at once. It's saved, so it may only grow.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Shown {
    title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    note: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    has_failed: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    is_looking: bool,
    /// There's nothing to say.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    is_silent: bool,
    /// The same, but it takes the place of a note that's there already.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    is_empty: bool,
    /// See [`Changed::from`], as clients call it.
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<String>,
    /// How often somebody has taken something back since, or put it back again. Each time, the list has another address,
    /// because clients may keep what they've read.
    #[serde(skip_serializing_if = "is_zero")]
    times_undone: usize,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde wants it like this"
)]
fn is_zero(count: &usize) -> bool {
    *count == 0
}

impl Shown {
    fn of(changed: &Changed) -> Self {
        Self::deserialize(&changed.extra).unwrap_or_default()
    }
}

/// `None` if there's nothing to show.
pub fn summary(talk: Talk, changed: &Changed) -> Option<Summary> {
    let shown = Shown::of(changed);
    (!shown.is_silent).then(|| summary_with(talk, changed.turn, shown))
}

fn summary_with(talk: Talk, turn: PromptId, shown: Shown) -> Summary {
    let list = Content::Changes {
        talk,
        turn,
        is_whole: false,
    };
    Summary {
        title: shown.title,
        note: shown.note,
        tone: tone(shown.has_failed),
        is_looking: shown.is_looking,
        is_empty: shown.is_empty,
        from: shown.from,
        list: address(&list, shown.times_undone),
    }
}

/// What comes after the `?` is only there to make it another one.
pub fn address(list: &Content, times_undone: usize) -> String {
    match times_undone {
        0 => list.uri(),
        times => format!("{}?{times}", list.uri()),
    }
}

/// The same turn after somebody has taken something back in it. The report says that already.
pub fn after_undo(before: &Changed, report: &Report) -> Changed {
    let line = words::line(&report.evidence).unwrap_or_else(nothing);
    Changed {
        extra: json!(Shown {
            title: line.title,
            note: line.note,
            has_failed: line.has_failed,
            times_undone: report.evidence.undone.len(),
            ..Shown::of(before)
        }),
        is_late: true,
        all: serde_json::to_string(report).unwrap_or_default().into(),
        ..before.clone()
    }
}

/// The same for what nobody has saved.
fn summary_of(report: &Report, list: &Content) -> Summary {
    let line = words::line(&report.evidence);
    let is_empty = line.is_none();
    let line = line.unwrap_or_else(nothing);
    Summary {
        title: line.title,
        note: line.note,
        tone: tone(line.has_failed),
        is_looking: false,
        is_empty,
        from: None,
        list: list.uri(),
    }
}

fn nothing() -> words::Line {
    words::Line {
        title: "Nothing changed".into(),
        note: String::new(),
        has_failed: false,
    }
}

/// Everything behind the line of a turn, or of the whole session up to there. Blocks. `None` if nobody has looked at it.
pub fn list(
    reader: &Reader,
    talk: Talk,
    turn: PromptId,
    is_whole: bool,
) -> Result<Option<changes::Changes>, StoreError> {
    let all = reader.all_changed(..=turn)?;
    let content = Content::Changes {
        talk,
        turn,
        is_whole: true,
    };
    if is_whole {
        let is_known = !all.known.is_empty();
        return Ok(is_known.then(|| {
            let whole = together(&all, None);
            let mut list = list_of(&whole, talk, false);
            list.summary = Some(summary_of(&whole, &content));
            list
        }));
    }
    let Some(changed) = reader.changed(turn)? else {
        return Ok(None);
    };
    let mut list = list_of(&report_in(&changed).unwrap_or_default(), talk, true);
    list.summary = Some(summary_with(talk, turn, Shown::of(&changed)));
    let has_others = all.known.iter().filter_map(report_in).count() > 1;
    list.session = has_others.then(|| {
        let total = words::total(&together(&all, None).evidence);
        let undone = all.known.iter().map(|it| Shown::of(it).times_undone);
        WholeSession {
            files: total.files,
            added: total.added,
            removed: total.removed,
            list: address(&content, undone.sum()),
        }
    });
    Ok(Some(list))
}

/// `None` if there was nothing to look at.
pub fn report_in(changed: &Changed) -> Option<Report> {
    serde_json::from_str(&changed.all).ok()
}

/// What has come of several turns, and then of the one that's still running.
fn together(all: &AllChanged, running: Option<Report>) -> Report {
    let mut known: Vec<(Vec<PromptId>, Report)> = Vec::new();
    for changed in &all.known {
        match (report_in(changed), known.last_mut()) {
            (Some(report), _) => known.push((vec![changed.turn], report)),
            (None, Some((turns, _))) => turns.push(changed.turn),
            (None, None) => {}
        }
    }
    known.extend(running.map(|report| (Vec::new(), report)));
    let mut whole = Report::together(known);
    let unseen = (all.unknown > 0).then_some(Gap::Unseen(all.unknown));
    whole.evidence.gaps.extend(unseen);
    whole
}

/// The same without a summary.
fn list_of(report: &Report, talk: Talk, can_undo: bool) -> changes::Changes {
    let output = |call: &str| {
        let call = ExecutionId(uuid::Uuid::try_parse(call).ok()?);
        Some(reference(
            &Content::Output { talk, call },
            None,
            "text/plain",
        ))
    };
    let around = Surroundings {
        output: &output,
        can_undo,
        ..around(report)
    };
    words::list(&report.evidence, &around)
}

/// What it takes to know how people call the files in there.
pub fn around(report: &Report) -> Surroundings<'_> {
    Surroundings {
        top: &report.top,
        folder: &report.folder,
        output: &|_| None,
        can_undo: false,
    }
}

/// Waits until everything is known about this turn. Blocks.
pub fn wait(host: &Arc<Host>, talk: Talk, turn: PromptId) -> Result<(), Fault> {
    let changed = talk.read(&host.store)?.changed(turn)?;
    if !changed.is_some_and(|changed| Shown::of(&changed).is_looking) {
        return Ok(());
    }
    let (answer, is_known) = mpsc::channel();
    let job = Job::WaitForChanges { turn, answer };
    host.sessions.send(host, talk.session, job);
    // If this fails, nobody will ever know more.
    let _ = is_known.recv_timeout(LONGEST_WAIT);
    Ok(())
}

/// What has changed in the last turn, or in all of them up to now. Blocks.
pub fn latest(
    host: &Arc<Host>,
    session: SessionId,
    is_whole: bool,
    call: Option<ExecutionId>,
) -> Result<changes::Changes, Fault> {
    let talk = Talk::from(session);
    let Some(UntilNow { from, mut report }) = running(host, session, call)? else {
        return saved(host, talk, is_whole);
    };
    if is_whole {
        // Whatever somebody has said before about the turns from there on is in the report, too.
        report = together(&talk.read(&host.store)?.all_changed(..from)?, Some(report));
    }
    let mut list = list_of(&report, talk, false);
    let content = Content::LatestChanges {
        session,
        is_whole,
        call,
    };
    list.summary = Some(summary_of(&report, &content));
    Ok(list)
}

/// What has come of the turn that's running. `None` if nothing is. Blocks.
pub fn running(
    host: &Arc<Host>,
    session: SessionId,
    call: Option<ExecutionId>,
) -> Result<Option<UntilNow>, Fault> {
    let (answer, found) = mpsc::channel();
    let job = Job::ShowChanges { call, answer };
    host.sessions.send(host, session, job);
    let found = match found.recv_timeout(LONGEST_WAIT) {
        Ok(found) => found,
        Err(RecvTimeoutError::Disconnected) => return Ok(None),
        Err(RecvTimeoutError::Timeout) => None,
    };
    let found = found.ok_or_else(|| unseen("Sepulkit couldn't look at what has changed."))?;
    Ok(Some(found))
}

/// The same if everything is on the disk.
fn saved(host: &Arc<Host>, talk: Talk, is_whole: bool) -> Result<changes::Changes, Fault> {
    let newest = talk.read(&host.store)?.heads(None, 1)?.pop();
    let newest = newest.ok_or_else(|| unseen("This session has no turn yet."))?;
    wait(host, talk, newest.id)?;
    let list = list(&talk.read(&host.store)?, talk, newest.id, is_whole)?;
    list.ok_or_else(|| {
        unseen(match is_whole {
            true => "Nobody has looked at what has changed in this session.",
            false => "Nobody has looked at what has changed in the last turn of this session.",
        })
    })
}

fn unseen(why: &str) -> Fault {
    Fault::new(ahp::NOT_FOUND, why)
}

fn tone(has_failed: bool) -> Tone {
    match has_failed {
        true => Tone::Failed,
        false => Tone::Quiet,
    }
}

/// Gives an address to all differences that are too much for one answer.
pub fn shorten(list: &mut changes::Changes, talk: Talk, turn: PromptId, is_whole: bool) {
    let mut size = 0;
    let files = list.files.iter_mut().chain(&mut list.others);
    for (file, changed) in files.enumerate() {
        for (at, difference) in changed.differences.iter_mut().enumerate() {
            let length = difference.diff.as_ref().map_or(0, String::len);
            size += length;
            if size > MOST_IN_LIST {
                size -= length;
                let content = Content::Difference {
                    talk,
                    turn,
                    is_whole,
                    file,
                    at,
                };
                difference.diff = None;
                difference.content = Some(reference(&content, Some(length), "text/x-diff"));
            }
        }
    }
}

fn reference(content: &Content, size: Option<usize>, content_type: &str) -> ContentRef {
    ContentRef {
        uri: content.uri(),
        size_hint: size.and_then(|size| i64::try_from(size).ok()),
        content_type: Some(content_type.to_owned()),
        nonce: None,
        extra: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::{
        super::testing::{GATHER, Testing, prompt},
        *,
    };

    /// Somebody has looked at the files of a turn for so long that it has ended without them. In the meantime, something
    /// has ended in the background, and its turn is due at the very moment when the files are known.
    #[test]
    fn a_turn_that_starts_together_with_a_late_result_is_shown() {
        let mut testing = Testing::new();
        let first = testing.turn();
        let open = &mut testing.open;
        open.changes.unsaid = Some(first);
        let next = prompt(Author::Sepulkit, Delivery::Wake);
        let id = next.id;
        open.report(Input::Prompt(next));
        thread::sleep(GATHER);
        open.take_found(Found {
            turn: first,
            from: None,
            line: None,
            report: "{}".into(),
        });
        assert_eq!(open.agent.agent().turn(), Some(id));
        let shown = open.chat.active_turn.as_ref();
        assert_eq!(shown.map(|turn| names::prompt_id(&turn.id)), Some(id));
    }
}
