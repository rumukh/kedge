//! Sends requests and reads the streams that come back.

use std::{collections::VecDeque, error::Error, future::pending, sync::Arc, time::Duration};

use futures_util::{StreamExt, stream};
use reqwest::{
    Client, Response,
    header::{ACCEPT, CONTENT_TYPE, HeaderName, HeaderValue},
    redirect::Policy,
};
use sepulkit_core::{
    message::{AssistantMessage, Usage},
    model::{Expected, MakeWay, ModelError, ModelErrorKind, ReplyEvent, ReplyStream},
};
use tokio::{
    select,
    time::{Instant, sleep_until, timeout_at},
};

use crate::{
    access::{Model, Secrets},
    api::{Api, Prepared, Progress, ReadReply},
    company::Company,
    error::{Complaint, error, retry_after, shorten},
    estimate,
    sse::Decoder,
};

/// How long to wait for a server.
///
/// These are generous, because giving up on a model that's only thinking costs money: the same
/// request would be sent again and think just as long. A connection that's dead is noticed much
/// sooner, because an open one is checked every few seconds.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Until there's a connection.
    pub connect: Duration,
    /// From sending the request until the first byte of the reply. In tests with the highest
    /// effort it took up to 9 seconds.
    pub first_byte: Duration,
    /// Between two pieces of a reply. In tests with the highest effort it was up to 4 seconds.
    pub silence: Duration,
    /// How long to go on reading when a reply that has to [make way](MakeWay) could end.
    ///
    /// If that was its last piece, the server says so in this time, and also what the reply has cost. In
    /// tests, that took up to 0.24 seconds. And Copilot sometimes sends everything at once that a GPT
    /// has thought, so more of it may already be finished.
    pub more: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(20),
            first_byte: Duration::from_secs(300),
            silence: Duration::from_secs(180),
            more: Duration::from_millis(300),
        }
    }
}

/// How often an open connection is checked, and how long the answer may take.
const CHECK: Duration = Duration::from_secs(15);

/// How long an unused connection is kept. Copilot's server closes it after 2 minutes, and a
/// request at that very moment would fail. A new one costs about 0.3 seconds.
pub(crate) const KEEP: Duration = Duration::from_secs(100);

/// After a reply is complete, only the number of its tokens can still follow.
const REST: Duration = Duration::from_secs(2);

pub(crate) struct Http {
    client: Client,
    limits: Limits,
}

pub(crate) enum Failure {
    /// The server doesn't accept the credential.
    Credential(ModelError),
    /// The model can't hear.
    Hearing(ModelError),
    /// The server may not know something that's in the request.
    Format(ModelError),
    Other(ModelError),
}

/// On Linux, this only happens without the certificates of the system, such as in a small container.
pub(crate) const NO_NETWORK: &str = match cfg!(target_os = "linux") {
    true => "Can't use the network. Maybe the package `ca-certificates` is missing",
    false => "Can't use the network",
};

impl Http {
    pub fn new(limits: Limits) -> Result<Self, ModelError> {
        let client = Client::builder()
            .connect_timeout(limits.connect)
            .http2_keep_alive_interval(CHECK)
            .http2_keep_alive_timeout(CHECK)
            .http2_keep_alive_while_idle(true)
            .tcp_keepalive(CHECK)
            .pool_idle_timeout(KEEP)
            // A credential only goes where it belongs.
            .redirect(Policy::none())
            .build()
            .map_err(|reason| connection(&reason, NO_NETWORK))?;
        Ok(Self { client, limits })
    }

    /// Sends a request. `reader` turns the events of the answer into a reply.
    pub async fn ask(
        &self,
        model: &Arc<Model>,
        prepared: Prepared,
        reader: Box<dyn ReadReply>,
        way: MakeWay,
        expected: Expected,
    ) -> Result<ReplyStream, Failure> {
        let endpoint = &model.endpoint;
        let mut request = self
            .client
            .post(endpoint.url.clone())
            .headers(endpoint.headers.clone())
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .header(ACCEPT, HeaderValue::from_static("text/event-stream"));
        if endpoint.api == Api::Messages {
            request = request.header(VERSION.0, VERSION.1);
            let betas = [
                (prepared.strict || prepared.drops_thoughts).then_some(STRICT),
                prepared.changes_effort.then_some(CHANGED_EFFORT),
            ];
            let betas: Vec<_> = betas.into_iter().flatten().collect();
            if !betas.is_empty() {
                let name = match model.is_sent_on() {
                    true => "x-anthropic-beta",
                    false => "anthropic-beta",
                };
                request = request.header(name, betas.join(","));
            }
        }
        let first_byte = Instant::now() + self.limits.first_byte;
        let response = timeout_at(first_byte, request.body(prepared.body).send())
            .await
            .map_err(|_| Failure::Other(silent("didn't answer", self.limits.first_byte)))?
            .map_err(|reason| {
                Failure::Other(connection(&reason, "Can't reach the model's server"))
            })?;
        let status = response.status().as_u16();
        tracing::debug!(status, api = ?endpoint.api, "answer");
        if status >= 400 {
            return Err(refusal(response, model, first_byte).await);
        }
        let kind = response.headers().get(CONTENT_TYPE);
        let kind = kind.and_then(|kind| kind.to_str().ok()).unwrap_or_default();
        if status != 200 || !kind.starts_with("text/event-stream") {
            return Err(Failure::Other(error(
                ModelErrorKind::Protocol,
                format!("The model's server answered with something else ({status}, {kind})."),
            )));
        }
        let reading = Reading {
            response,
            model: model.clone(),
            decoder: Decoder::default(),
            reader: Some(reader),
            ready: VecDeque::new(),
            next_byte: first_byte,
            limits: self.limits,
            way,
            ending: None,
            held: Vec::new(),
            expected,
            short_cache: prepared.short_cache,
        };
        Ok(stream::unfold(reading, |mut reading| async {
            Some((reading.next().await?, reading))
        })
        .boxed())
    }
}

const VERSION: (HeaderName, HeaderValue) = (
    HeaderName::from_static("anthropic-version"),
    HeaderValue::from_static("2023-06-01"),
);

/// Claude then says which earlier thoughts were lost, and why. And it does as the request says with those.
const STRICT: &str = "thinking-binding-controls-2026-08-01";

/// Claude then accepts a new effort within the conversation.
const CHANGED_EFFORT: &str = "mid-conversation-output-config-2026-07-01";

/// A reply on its way. Dropping it cancels the request.
struct Reading {
    response: Response,
    model: Arc<Model>,
    decoder: Decoder,
    /// There's none after the end.
    reader: Option<Box<dyn ReadReply>>,
    ready: VecDeque<Result<ReplyEvent, ModelError>>,
    /// When the next byte has to be here.
    next_byte: Instant,
    limits: Limits,
    way: MakeWay,
    /// Only there as long as the reply has to make way.
    ending: Option<Ending>,
    /// What there is to show of a piece that may be left out.
    held: Vec<ReplyEvent>,
    expected: Expected,
    /// See [`ModelRequest::short_cache`](sepulkit_core::model::ModelRequest::short_cache).
    short_cache: bool,
}

/// How a reply ends that has to make way.
struct Ending {
    /// So many pieces had begun when somebody wanted that. All of them get finished.
    pieces: usize,
    /// They are. The reply ends at this time, with everything that's finished by then.
    at: Option<Instant>,
}

impl Reading {
    async fn next(&mut self) -> Option<Result<ReplyEvent, ModelError>> {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return Some(event);
            }
            let reader = self.reader.take()?;
            self.go_on(reader).await;
        }
    }

    /// Reads the next bytes, or finishes the reply.
    async fn go_on(&mut self, mut reader: Box<dyn ReadReply>) {
        let more = match reader.progress() {
            Progress::Ended => Ok(false),
            Progress::Writing | Progress::Complete => self.read(&mut *reader).await,
        };
        // Maybe the last bytes had both, the end of a piece and what went wrong after that.
        let ending = self.ending.as_ref();
        let can_end = ending.is_some_and(|ending| reader.finished() >= ending.pieces);
        let end = match more {
            Ok(true) => {
                self.reader = Some(reader);
                return;
            }
            // Whatever happens after the end of a reply, it has been paid for.
            _ if reader.progress() != Progress::Writing => {
                let reply = reader.finish(&mut self.held);
                Ok(ReplyEvent::Finished(Box::new(self.with_cost(reply))))
            }
            // The same goes for everything that's finished.
            _ if can_end => {
                self.held.clear();
                Ok(ReplyEvent::Finished(Box::new(self.make_way(reader))))
            }
            Ok(false) => {
                let reason = "The reply broke off before it was complete.";
                Err(error(ModelErrorKind::Connection, reason))
            }
            Err(reason) => Err(presentable(reason, &self.model.endpoint.secrets)),
        };
        self.show_held();
        self.ready.push_back(end);
    }

    /// Anthropic only says how many tokens there were.
    fn with_cost(&self, reply: AssistantMessage) -> AssistantMessage {
        let usage = reply.usage.map(|usage| match usage.cost {
            None if self.model.company.is_some() => Usage {
                cost: estimate::by_list(&usage, &self.model, self.short_cache),
                ..usage
            },
            _ => usage,
        });
        AssistantMessage { usage, ..reply }
    }

    fn make_way(&self, reader: Box<dyn ReadReply>) -> AssistantMessage {
        let reply = reader.make_way();
        tracing::debug!(model = reply.model, "a reply has made way");
        let told = reply.usage.unwrap_or_default();
        let usage = estimate::complete(told, self.expected, &self.model, self.short_cache);
        AssistantMessage {
            usage: Some(usage),
            ..reply
        }
    }

    /// Reads the next bytes, or looks what's wanted now. Returns false if there's nothing more to wait
    /// for.
    async fn read(&mut self, reader: &mut dyn ReadReply) -> Result<bool, ModelError> {
        self.look_at_way(reader);
        if !self.ready.is_empty() {
            return Ok(true);
        }
        let is_writing = reader.progress() == Progress::Writing;
        let ending = self.ending.as_ref();
        let end = ending.and_then(|ending| ending.at).filter(|_| is_writing);
        let chunk = select! {
            // Whatever has arrived by then still counts, also if nobody has had the time to look at it.
            biased;
            () = self.way.changes_from(ending.is_some()) => return Ok(true),
            chunk = timeout_at(self.next_byte, self.response.chunk()) => chunk,
            () = until(end) => return Ok(false),
        };
        let chunk = chunk
            .map_err(|_| silent("fell silent", self.limits.silence))?
            .map_err(|reason| connection(&reason, "The connection to the model broke"))?;
        let Some(chunk) = chunk else {
            return Ok(false);
        };
        let mut events = Vec::new();
        self.decoder.push(&chunk, &mut events).map_err(|_| {
            error(
                ModelErrorKind::Protocol,
                "The model's server sent an endless event.",
            )
        })?;
        for event in events {
            reader.event(&event, &mut self.held)?;
            if self.stays(reader) {
                self.show_held();
            }
        }
        let limit = match reader.progress() {
            Progress::Writing => self.limits.silence,
            Progress::Complete | Progress::Ended => REST,
        };
        self.next_byte = Instant::now() + limit;
        Ok(true)
    }

    /// Somebody may want the reply to make way, or not any more.
    fn look_at_way(&mut self, reader: &dyn ReadReply) {
        if !self.way.is_wanted() {
            self.ending = None;
            return self.show_held();
        }
        let ending = self.ending.get_or_insert_with(|| Ending {
            pieces: reader.begun().max(1),
            at: None,
        });
        if reader.finished() >= ending.pieces {
            ending
                .at
                .get_or_insert_with(|| Instant::now() + self.limits.more);
        }
    }

    /// Whether everything that has arrived will be a part of the reply.
    fn stays(&self, reader: &dyn ReadReply) -> bool {
        let Some(ending) = &self.ending else {
            return true;
        };
        let finished = reader.finished();
        finished < ending.pieces || finished == reader.begun()
    }

    fn show_held(&mut self) {
        self.ready.extend(self.held.drain(..).map(Ok));
    }
}

async fn until(time: Option<Instant>) {
    match time {
        Some(time) => sleep_until(time).await,
        None => pending().await,
    }
}

/// Makes a message fit for the user. The credential goes first, because a part of it could remain
/// if the message was cut before.
pub(crate) fn presentable(mut reason: ModelError, secrets: &Secrets) -> ModelError {
    reason.message = shorten(&secrets.hide(&reason.message));
    reason
}

async fn refusal(response: Response, model: &Model, until: Instant) -> Failure {
    let (complaint, wait) = listen(response, model.company, until).await;
    let failure = match &complaint {
        it if it.is_about_credentials() => Failure::Credential,
        it if it.is_about_hearing() => Failure::Hearing,
        it if it.is_about_format() => Failure::Format,
        _ => Failure::Other,
    };
    let mut error = presentable(complaint.into_error(), &model.endpoint.secrets);
    error.retry_after = wait;
    failure(error)
}

/// What a server says about a request that it refused, and how long to wait before the next one.
pub(crate) async fn listen(
    mut response: Response,
    company: Option<&'static Company>,
    until: Instant,
) -> (Complaint, Option<Duration>) {
    const LONGEST: usize = 64 * 1024;
    let status = response.status().as_u16();
    let wait = retry_after(response.headers());
    let mut body = Vec::new();
    // The status alone says enough if there's nothing to read.
    while body.len() < LONGEST
        && let Ok(Ok(Some(chunk))) = timeout_at(until, response.chunk()).await
    {
        body.extend_from_slice(&chunk);
    }
    let complaint = Complaint::from_answer(company, status, &String::from_utf8_lossy(&body));
    (complaint, wait)
}

fn silent(what: &str, limit: Duration) -> ModelError {
    error(
        ModelErrorKind::Connection,
        format!("The model's server {what} for {} seconds.", limit.as_secs()),
    )
}

/// The message has the innermost reason, such as a name that can't be resolved. It never has the
/// address or a header.
pub(crate) fn connection(reason: &reqwest::Error, what: &str) -> ModelError {
    let mut innermost: &dyn Error = reason;
    while let Some(source) = innermost.source() {
        innermost = source;
    }
    let message = if std::ptr::addr_eq(innermost, reason) {
        format!("{what}.")
    } else {
        format!("{what}: {}", shorten(&innermost.to_string()))
    };
    error(ModelErrorKind::Connection, message)
}
