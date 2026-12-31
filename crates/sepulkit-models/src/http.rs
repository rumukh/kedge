//! Sends requests and reads the streams that come back.

use std::{collections::VecDeque, error::Error, time::Duration};

use futures_util::{StreamExt, stream};
use reqwest::{
    Client, Response,
    header::{ACCEPT, CONTENT_TYPE, HeaderName, HeaderValue},
    redirect::Policy,
};
use sepulkit_core::model::{ModelError, ModelErrorKind, ReplyEvent, ReplyStream};
use tokio::time::{Instant, timeout_at};

use crate::{
    access::Endpoint,
    api::{Api, Prepared, Progress, ReadReply},
    error::{Complaint, error, retry_after, shorten},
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
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(20),
            first_byte: Duration::from_secs(300),
            silence: Duration::from_secs(180),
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
    /// The server may not know something that's in the request.
    Format(ModelError),
    Other(ModelError),
}

/// On Linux, this only happens without the certificates of the system, such as in a small container.
const NO_NETWORK: &str = match cfg!(target_os = "linux") {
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
        endpoint: &Endpoint,
        prepared: Prepared,
        reader: Box<dyn ReadReply>,
    ) -> Result<ReplyStream, Failure> {
        let mut request = self
            .client
            .post(endpoint.url.clone())
            .headers(endpoint.headers.clone())
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .header(ACCEPT, HeaderValue::from_static("text/event-stream"));
        if endpoint.api == Api::Messages {
            request = request.header(VERSION.0, VERSION.1);
            let betas = [
                prepared.strict.then_some(STRICT),
                prepared.changes_effort.then_some(CHANGED_EFFORT),
            ];
            let betas: Vec<_> = betas.into_iter().flatten().collect();
            if !betas.is_empty() {
                request = request.header("anthropic-beta", betas.join(","));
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
            return Err(refusal(response, endpoint, first_byte).await);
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
            endpoint: endpoint.clone(),
            decoder: Decoder::default(),
            reader: Some(reader),
            ready: VecDeque::new(),
            next_byte: first_byte,
            silence: self.limits.silence,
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

/// Claude then says which earlier thoughts were lost, and why.
const STRICT: &str = "thinking-binding-controls-2026-08-01";

/// Claude then accepts a new effort within the conversation.
const CHANGED_EFFORT: &str = "mid-conversation-output-config-2026-07-01";

/// A reply on its way. Dropping it cancels the request.
struct Reading {
    response: Response,
    endpoint: Endpoint,
    decoder: Decoder,
    /// There's none after the end.
    reader: Option<Box<dyn ReadReply>>,
    ready: VecDeque<Result<ReplyEvent, ModelError>>,
    /// When the next byte has to be here.
    next_byte: Instant,
    silence: Duration,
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
        let mut shown = Vec::new();
        let more = match reader.progress() {
            Progress::Ended => Ok(false),
            Progress::Writing | Progress::Complete => self.read(&mut *reader, &mut shown).await,
        };
        let end = match more {
            Ok(true) => {
                self.reader = Some(reader);
                None
            }
            // Whatever happens after the end of a reply, it has been paid for.
            _ if reader.progress() != Progress::Writing => {
                let reply = Box::new(reader.finish(&mut shown));
                Some(Ok(ReplyEvent::Finished(reply)))
            }
            Ok(false) => {
                let reason = "The reply broke off before it was complete.";
                Some(Err(error(ModelErrorKind::Connection, reason)))
            }
            Err(reason) => Some(Err(presentable(reason, &self.endpoint))),
        };
        self.ready.extend(shown.into_iter().map(Ok));
        self.ready.extend(end);
    }

    /// Reads the next bytes. Returns false if there are no more.
    async fn read(
        &mut self,
        reader: &mut dyn ReadReply,
        shown: &mut Vec<ReplyEvent>,
    ) -> Result<bool, ModelError> {
        let chunk = timeout_at(self.next_byte, self.response.chunk())
            .await
            .map_err(|_| silent("fell silent", self.silence))?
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
            reader.event(&event, shown)?;
        }
        let limit = match reader.progress() {
            Progress::Writing => self.silence,
            Progress::Complete | Progress::Ended => REST,
        };
        self.next_byte = Instant::now() + limit;
        Ok(true)
    }
}

/// Makes a message fit for the user. The credential goes first, because a part of it could remain
/// if the message was cut before.
fn presentable(mut reason: ModelError, endpoint: &Endpoint) -> ModelError {
    reason.message = shorten(&endpoint.hide(&reason.message));
    reason
}

/// What the server says about a request that it refused.
async fn refusal(mut response: Response, endpoint: &Endpoint, until: Instant) -> Failure {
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
    let complaint = Complaint::from_answer(status, &String::from_utf8_lossy(&body));
    let failure = match &complaint {
        it if it.is_about_credentials() => Failure::Credential,
        it if it.is_about_format() => Failure::Format,
        _ => Failure::Other,
    };
    let mut error = presentable(complaint.into_error(), endpoint);
    error.retry_after = wait;
    failure(error)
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
