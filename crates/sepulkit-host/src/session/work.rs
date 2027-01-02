//! What an agent wants done: asking models and running tools.
//!
//! All of it runs apart from the thread of the session, and its results come back as jobs. An
//! agent waits for each of them, so a crash in here has to be reported like any other end.

use std::{
    any::Any,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use futures_util::{FutureExt, StreamExt};
use sepulkit_changes::watch::{Call, Watcher};
use sepulkit_contain::be_silent_if_ending;
use sepulkit_core::{
    agent::{Input, Moment, Work},
    id::{ExecutionId, RequestId},
    message::{Part, Picture},
    model::{MakeWay, ModelError, ModelErrorKind, ModelProvider, ModelRequest, ReplyEvent},
    tool::{FindInstructions, ToolContext, ToolOutcome, Workplace},
};
use sepulkit_extensions as extensions;
use sepulkit_tools::{Hidden, Ongoing};
use tokio::task::AbortHandle;
use tokio_util::sync::CancellationToken;

use super::{Job, pictures::Pictures};
use crate::{extensions as desk, host::Host, sessions::Inbox};

/// How much of a running command's output clients get, in bytes. They have the whole output when
/// it has ended.
const LIVE_OUTPUT: usize = 8_000;

/// A question to a model or to extensions. Dropping it cancels that.
pub struct Asking {
    task: AbortHandle,
    /// Only for the reply of a model.
    way: MakeWay,
}

impl Asking {
    pub fn make_way(&self, is_wanted: bool) {
        self.way.set(is_wanted);
    }
}

impl From<AbortHandle> for Asking {
    fn from(task: AbortHandle) -> Self {
        let way = MakeWay::default();
        Self { task, way }
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// `folder` is where the agent works.
pub fn ask(
    host: &Host,
    request: RequestId,
    question: ModelRequest,
    folder: PathBuf,
    cancel: CancellationToken,
    reports: Inbox,
) -> Asking {
    let models = host.provider_of(&question.model);
    let mut pictures = Pictures::new(folder, host.store.blobs());
    let way = MakeWay::default();
    let wanted = way.clone();
    let task = host.work.spawn(async move {
        let question = (question, wanted);
        let relayed = relay(&*models, request, question, &mut pictures, &reports);
        let relayed = AssertUnwindSafe(relayed).catch_unwind();
        let error = match cancel.run_until_cancelled(relayed).await {
            // The user has stopped the turn, so the agent is about to abort the request itself.
            None | Some(Ok(Ok(()))) => return,
            Some(Ok(Err(error))) => error,
            Some(Err(panic)) => ModelError {
                kind: ModelErrorKind::Protocol,
                message: format!("Sepulkit's model client crashed: {}", words(&*panic)),
                retry_after: None,
            },
        };
        be_silent_if_ending();
        reports.send(Job::Report(Input::ReplyFailed { request, error }));
    });
    Asking {
        task: task.abort_handle(),
        way,
    }
}

async fn relay(
    models: &dyn ModelProvider,
    request: RequestId,
    (question, way): (ModelRequest, MakeWay),
    pictures: &mut Pictures,
    reports: &Inbox,
) -> Result<(), ModelError> {
    tracing::debug!(%request, model = question.model, "asking the model");
    let start = Instant::now();
    let report = |event| reports.send(Job::Report(Input::Reply { request, event }));
    let show = |found: Vec<(String, Picture)>| {
        for (address, picture) in found {
            reports.send(Job::Report(Input::Picture {
                request,
                address,
                picture,
            }));
        }
    };
    let mut reply = models.reply(question, way).await?;
    while let Some(event) = reply.next().await {
        let event = match event? {
            // It goes on after its pictures. So they have to be there before the rest of it.
            ReplyEvent::Text(mut text) => {
                let mut start = 0;
                for (place, images) in pictures.add(&text) {
                    let rest = text.split_off(place - start);
                    report(ReplyEvent::Text(std::mem::replace(&mut text, rest)));
                    show(pictures.find(images).await);
                    start = place;
                }
                if !text.is_empty() {
                    report(ReplyEvent::Text(text));
                }
                continue;
            }
            event => event,
        };
        // The text before this is complete.
        let images = pictures.finish();
        show(pictures.find(images).await);
        let is_last = matches!(event, ReplyEvent::Finished(_));
        if is_last {
            tracing::debug!(%request, took = ?start.elapsed(), "the model has answered");
        }
        report(event);
        if is_last {
            return Ok(());
        }
    }
    Err(broke_off())
}

fn broke_off() -> ModelError {
    ModelError {
        kind: ModelErrorKind::Connection,
        message: "The reply of the model broke off.".into(),
        retry_after: None,
    }
}

/// Sends a request only so that the server keeps the conversation in its cache for longer. Nobody
/// waits for it, so a failure is only worth a line in the log. After `left`, it's too late.
pub fn refresh(
    host: &Host,
    request: RequestId,
    question: ModelRequest,
    left: Duration,
    reports: Inbox,
) -> Asking {
    let models = host.provider_of(&question.model);
    let task = host.work.spawn(async move {
        let asked = async {
            let mut reply = models.reply(question, MakeWay::default()).await?;
            while let Some(event) = reply.next().await {
                if let ReplyEvent::Finished(reply) = event? {
                    return Ok(reply.usage.unwrap_or_default());
                }
            }
            Err(broke_off())
        };
        let asked = AssertUnwindSafe(asked).catch_unwind();
        let result = match tokio::time::timeout(left, asked).await {
            Ok(Ok(result)) => result.map_err(|error| error.kind),
            Ok(Err(panic)) => {
                tracing::error!("Sepulkit's model client crashed: {}", words(&*panic));
                Err(ModelErrorKind::Protocol)
            }
            Err(_) => Err(ModelErrorKind::Connection),
        };
        match &result {
            Ok(usage) => {
                let (read, input) = (usage.cache_read, usage.input);
                tracing::info!(%request, read, input, "kept a conversation in the cache");
            }
            Err(problem) => {
                tracing::info!(%request, ?problem, "couldn't keep a conversation in the cache");
            }
        }
        reports.send(Job::Report(Input::Refreshed { request, result }));
    });
    task.abort_handle().into()
}

/// Asks extensions whether they have something to say.
pub fn consult(
    host: &Host,
    request: RequestId,
    moment: Moment,
    place: extensions::Place,
    cancel: CancellationToken,
    reports: Inbox,
) -> Asking {
    let (all, hidden) = (host.extensions.all.clone(), host.hidden.clone());
    let task = host.work.spawn(async move {
        // They stop when nobody waits for them any more.
        let _stop = cancel.clone().drop_guard();
        let asked = desk::consult(&all, &moment, &place, &cancel);
        let asked = AssertUnwindSafe(asked).catch_unwind();
        let (mut notes, news) = match cancel.run_until_cancelled(asked).await {
            None => return,
            Some(Ok(said)) => said,
            // The agent goes on without them.
            Some(Err(panic)) => {
                tracing::error!("asking extensions crashed: {}", words(&*panic));
                (Vec::new(), None)
            }
        };
        // They can read files of the project, too.
        for (_, note) in &mut notes {
            hidden.hide_in_parts(&mut note.parts);
        }
        reports.send(Job::Advised {
            request,
            notes,
            news,
        });
    });
    task.abort_handle().into()
}

pub fn check(
    host: &Arc<Host>,
    work: Work,
    place: Workplace,
    cancel: CancellationToken,
    reports: Inbox,
) {
    let tool = host.tools.get(&work.tool);
    let here = host.clone();
    host.work.spawn_blocking(move || {
        let check = catch_unwind(AssertUnwindSafe(|| match tool {
            Some(tool) => {
                let check = tool.check(&work.arguments, &place)?;
                desk::guard(&here, &work, &place, check, &cancel)
            }
            None => Err(format!("There's no tool called \"{}\".", work.tool)),
        }));
        let check = check.unwrap_or_else(|panic| {
            Err(format!(
                "The tool crashed before it ran: {}",
                words(&*panic)
            ))
        });
        if check.is_err() {
            be_silent_if_ending();
        }
        let call = work.call;
        reports.send(Job::Report(Input::Checked { call, check }));
    });
}

/// A running call. Dropping it cancels the call.
pub struct Running {
    pub cancel: CancellationToken,
    /// See [`ToolContext::detach`].
    pub detach: CancellationToken,
    pub output: Arc<LiveOutput>,
    /// When clients last got some of the output.
    pub shown: Option<Instant>,
    /// When there's more to show.
    pub show_at: Option<Instant>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// For whoever looks after what changes.
pub struct Seen {
    pub watcher: Watcher,
    /// `None` if the call changes nothing.
    pub call: Option<Call>,
}

#[expect(clippy::too_many_arguments, reason = "each of them is something else")]
pub fn run(
    host: &Host,
    work: Work,
    place: Workplace,
    instructions: Arc<FindInstructions>,
    scratch: PathBuf,
    cancel: CancellationToken,
    reports: Inbox,
    seen: Seen,
) -> Running {
    let Seen { watcher, mut call } = seen;
    let (mut seen, call) = (call.take(), work.call);
    let output = Arc::new(LiveOutput {
        call,
        text: Mutex::default(),
        reports: reports.clone(),
    });
    let detach = CancellationToken::new();
    let context = ToolContext {
        execution: call,
        place,
        scratch,
        approved: work.approved.clone(),
        blobs: host.store.blobs(),
        cancel: cancel.clone(),
        detach: detach.clone(),
        live_output: {
            let (output, hidden) = (output.clone(), host.hidden.clone());
            Arc::new(move |text: &str| output.add(&hidden.hide(text)))
        },
        instructions,
    };
    let tool = host.tools.get(&work.tool);
    let (ongoing, hidden) = (host.ongoing.clone(), host.hidden.clone());
    host.work.spawn(async move {
        tracing::debug!(%call, tool = work.tool, "a call starts");
        let start = Instant::now();
        let run = async {
            let work = Arc::new(work);
            if let Some(seen) = &mut seen {
                seen.begins(&work, &context.place).await;
            }
            match tool {
                // The user was faster than the disk.
                _ if context.cancel.is_cancelled() => failed("It never started.".into()),
                Some(tool) => {
                    let arguments = Arc::unwrap_or_clone(work).arguments;
                    tool.run(arguments, context).await
                }
                None => failed(format!("There's no tool called \"{}\".", work.tool)),
            }
        };
        let outcome = AssertUnwindSafe(run).catch_unwind().await;
        let mut outcome = outcome.unwrap_or_else(|panic| {
            let problem = words(&*panic);
            failed(format!(
                "The tool crashed while it ran, so it may have done only a part: {problem}"
            ))
        });
        // Before anything of it is saved, shown or sent.
        hidden.hide_in_outcome(&mut outcome);
        if outcome.is_error {
            be_silent_if_ending();
        }
        let goes_on = outcome.background.is_some();
        tracing::debug!(%call, took = ?start.elapsed(), goes_on, "a call has ended");
        if let Some(seen) = seen {
            seen.ends(&outcome).await;
        }
        reports.send(Job::Report(Input::Ran { call, outcome }));
        if goes_on {
            report_end((ongoing, hidden), call, reports, watcher).await;
        }
    });
    Running {
        cancel,
        detach,
        output,
        shown: None,
        show_at: None,
    }
}

/// Waits for the end of what this call has left in the background.
pub fn follow(host: &Host, call: ExecutionId, reports: Inbox, watcher: Watcher) {
    let from = (host.ongoing.clone(), host.hidden.clone());
    host.work.spawn(report_end(from, call, reports, watcher));
}

async fn report_end(
    (ongoing, hidden): (Ongoing, Hidden),
    call: ExecutionId,
    reports: Inbox,
    watcher: Watcher,
) {
    let mut outcome = ongoing.end_of(call).await;
    outcome.iter_mut().for_each(|it| hidden.hide_in_outcome(it));
    // Otherwise, it may go on somewhere else.
    if let Some(outcome) = &outcome {
        watcher.background_ended(call, outcome);
    }
    let outcome = outcome.unwrap_or_default();
    tracing::debug!(%call, "what a call had left in the background has ended");
    reports.send(Job::Report(Input::BackgroundEnded { call, outcome }));
}

pub fn failed(problem: String) -> ToolOutcome {
    ToolOutcome {
        parts: vec![Part::Text(problem)],
        is_error: true,
        ..ToolOutcome::default()
    }
}

fn words(panic: &(dyn Any + Send)) -> &str {
    let text = panic.downcast_ref::<&str>().copied();
    let text = text.or_else(|| panic.downcast_ref::<String>().map(String::as_str));
    text.unwrap_or("for an unknown reason")
}

/// The end of what a running call has printed.
pub struct LiveOutput {
    call: ExecutionId,
    text: Mutex<LiveText>,
    reports: Inbox,
}

#[derive(Default)]
struct LiveText {
    end: String,
    /// The session knows that there's something new.
    is_reported: bool,
}

impl LiveOutput {
    fn add(&self, more: &str) {
        let mut text = self.text.lock().unwrap_or_else(PoisonError::into_inner);
        text.end.push_str(more);
        // Moving the rest costs time, so not for every line.
        if text.end.len() > 2 * LIVE_OUTPUT {
            cut(&mut text.end);
        }
        if !text.is_reported {
            text.is_reported = true;
            self.reports.send(Job::Output(self.call));
        }
    }

    pub fn take(&self) -> String {
        let mut text = self.text.lock().unwrap_or_else(PoisonError::into_inner);
        text.is_reported = false;
        cut(&mut text.end);
        text.end.clone()
    }
}

fn cut(text: &mut String) {
    if text.len() > LIVE_OUTPUT {
        let start = text.ceil_char_boundary(text.len() - LIVE_OUTPUT);
        // Better a whole line, if one starts nearby.
        let line = text[start..]
            .find('\n')
            .filter(|end| *end < LIVE_OUTPUT / 10);
        text.drain(..line.map_or(start, |end| start + end + 1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_end_of_a_long_output_is_kept() {
        let mut text = "ü".repeat(LIVE_OUTPUT);
        cut(&mut text);
        assert_eq!(text.len(), LIVE_OUTPUT);

        let mut text = "a line\n".repeat(LIVE_OUTPUT);
        cut(&mut text);
        assert!(text.starts_with("a line\n"));
        assert!(text.len() <= LIVE_OUTPUT);
    }
}
