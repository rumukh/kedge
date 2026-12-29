//! Our own requests, sent directly to the endpoint the SDK returned.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use copilot_sdk::rpc::{
    ProviderEndpoint, ProviderEndpointTransport, ProviderEndpointType, ProviderEndpointWireApi,
};
use futures_util::StreamExt;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};

use crate::agent::{Endpoint, Model};
use crate::convo::{Api, Reply};
use crate::secret::{Scrubber, Secret};
use crate::socket::Socket;
use crate::sse::SseDecoder;
use crate::wire::{self, CallError, Request, Shown};

/// Takes over what the SDK returned, as it tells callers to: every header, plus the key and the
/// session token if there are any.
pub fn usable(endpoint: ProviderEndpoint, scrubber: &Scrubber) -> Result<Endpoint, String> {
    let api = match (&endpoint.r#type, &endpoint.wire_api) {
        (ProviderEndpointType::Anthropic, _) => Api::Messages,
        (
            ProviderEndpointType::Openai | ProviderEndpointType::Azure,
            Some(ProviderEndpointWireApi::Responses),
        ) => Api::Responses,
        (ProviderEndpointType::Openai | ProviderEndpointType::Azure, _) => Api::ChatCompletions,
        (other, _) => return Err(format!("no support for an endpoint of type {other:?}")),
    };
    if matches!(
        endpoint.transport,
        Some(ProviderEndpointTransport::Websockets)
    ) {
        return Err("the endpoint asks for a WebSocket, which this spike doesn't have".to_owned());
    }
    let mut headers: Vec<(String, Secret)> = endpoint
        .headers
        .into_iter()
        .map(|(name, value)| (name, Secret::new(value)))
        .collect();
    let has_authorization = headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("authorization"));
    if let Some(key) = endpoint.api_key {
        if !has_authorization {
            headers.push((
                "Authorization".to_owned(),
                Secret::new(format!("Bearer {key}")),
            ));
        }
        scrubber.remember(&Secret::new(key));
    }
    let mut expires_at = None;
    if let Some(token) = endpoint.session_token {
        expires_at = token
            .expires_at
            .map(|time| {
                time::OffsetDateTime::parse(&time, &time::format_description::well_known::Rfc3339)
                    .map(Into::into)
                    .map_err(|_| "the session token has an unreadable expiry".to_owned())
            })
            .transpose()?;
        let value = Secret::new(token.token);
        scrubber.remember(&value);
        headers.push((token.header, value));
    }
    Ok(Endpoint {
        api,
        base_url: endpoint.base_url,
        headers,
        expires_at,
    })
}

/// How requests for the Responses API travel. The other APIs always use HTTP.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Http,
    /// Over a WebSocket, with the whole conversation in each request.
    Socket,
    /// Over a WebSocket, with only what the server doesn't know yet.
    SocketOnlyNew,
}

/// What one call looked like from outside.
#[derive(Clone, Debug)]
pub struct Measured {
    pub model: String,
    pub first_event: Option<Duration>,
    pub first_text: Option<Duration>,
    pub total: Duration,
    /// What the server says this call cost, if it says so.
    pub cost: Option<Value>,
}

pub struct Http {
    client: reqwest::Client,
    scrubber: Scrubber,
    /// Asks Claude to refuse a request in which something before a thinking block has changed.
    strict: bool,
    way: Way,
    /// One for each model, because Copilot doesn't let a connection change its model.
    sockets: tokio::sync::Mutex<HashMap<String, Socket>>,
    pub calls: Mutex<Vec<Measured>>,
    /// Signals the first event of each stream.
    pub streaming: tokio::sync::Notify,
    /// Field names seen in each kind of event, without values.
    pub shapes: Mutex<BTreeMap<String, BTreeSet<String>>>,
}

impl Http {
    pub fn new(scrubber: Scrubber, way: Way) -> Result<Self, String> {
        #[expect(deprecated, reason = "good enough here, but Sepulkit should use aws-lc")]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(120))
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Self {
            client,
            scrubber,
            strict: std::env::var_os("STRICT").is_some(),
            way,
            sockets: tokio::sync::Mutex::default(),
            calls: Mutex::default(),
            streaming: tokio::sync::Notify::new(),
            shapes: Mutex::default(),
        })
    }

    /// What the server's own model list says about endpoints. The SDK's list leaves this out.
    pub async fn advertised(&self, endpoint: &Endpoint) -> Result<Vec<(String, Value)>, CallError> {
        let url = format!("{}/models", endpoint.base_url.trim_end_matches('/'));
        let response = self
            .client
            .get(url)
            .headers(header_map(endpoint)?)
            .send()
            .await
            .map_err(|error| self.broken(error))?;
        let status = response.status().as_u16();
        let text = response.text().await.map_err(|error| self.broken(error))?;
        if status >= 400 {
            return Err(CallError::from_status(status, self.scrubber.scrub(&text)));
        }
        let list = wire::parse(&text)?;
        let entries = list["data"].as_array().cloned().unwrap_or_default();
        Ok(entries
            .iter()
            .map(|entry| {
                (
                    wire::text_of(&entry["id"]),
                    entry["supported_endpoints"].clone(),
                )
            })
            .collect())
    }

    /// Loses the connection, as a network change would.
    pub async fn drop_sockets(&self) -> usize {
        self.sockets.lock().await.drain().count()
    }

    /// Leaves the connection idle. Returns how long it lasted if the server ended it.
    pub async fn rest(&self, model: &str, time: Duration) -> Option<Duration> {
        let begin = Instant::now();
        let mut held = self.sockets.lock().await;
        let socket = held.get_mut(model)?;
        // Reading also answers the server's pings.
        let ended = tokio::time::timeout(time, socket.next()).await.is_ok();
        if ended {
            held.remove(model);
        }
        ended.then(|| begin.elapsed())
    }

    async fn call_over_socket(
        &self,
        endpoint: &Endpoint,
        request: &Request<'_>,
    ) -> Result<Reply, CallError> {
        let sent = Instant::now();
        // Taken out while in use, so a failed call leaves no broken connection behind.
        let mut held = self.sockets.lock().await;
        let mut socket = match held.remove(request.model) {
            Some(socket) => socket,
            None => Socket::open(endpoint).await?,
        };
        let body = wire::body(endpoint.api, request);
        socket.send(body, self.way == Way::SocketOnlyNew).await?;
        let mut assembler = wire::assembler(endpoint.api);
        let (mut first_event, mut first_text, mut cost) = (None, None, None);
        let mut id = String::new();
        while !assembler.is_finished() {
            let data = socket.next().await?;
            first_event.get_or_insert_with(|| sent.elapsed());
            self.note(&data, &mut cost);
            if assembler.event(&data)? != Shown::Nothing {
                first_text.get_or_insert_with(|| sent.elapsed());
            }
            if assembler.is_finished() {
                id = wire::text_of(&wire::parse(&data)?["response"]["id"]);
            }
        }
        record(request.model, 101, cost.as_ref());
        let reply = assembler.finish(request.model)?;
        socket.finished(&id, &reply.native);
        held.insert(request.model.to_owned(), socket);
        self.calls.lock().expect("calls lock").push(Measured {
            model: request.model.to_owned(),
            first_event,
            first_text,
            total: sent.elapsed(),
            cost,
        });
        Ok(reply)
    }

    fn broken(&self, error: reqwest::Error) -> CallError {
        CallError::Broken(self.scrubber.scrub(&error.without_url().to_string()))
    }

    fn note(&self, data: &str, cost: &mut Option<Value>) {
        let Ok(event) = serde_json::from_str::<Value>(data) else {
            return;
        };
        for place in ["/copilot_usage", "/response/copilot_usage"] {
            if let Some(found) = event.pointer(place) {
                *cost = Some(found.clone());
            }
        }
        let kind = event["type"].as_str().unwrap_or("chunk").to_owned();
        let mut shapes = self.shapes.lock().expect("shapes lock");
        collect_names(&event, String::new(), shapes.entry(kind).or_default());
    }
}

impl Model for Http {
    async fn call(&self, endpoint: &Endpoint, request: &Request<'_>) -> Result<Reply, CallError> {
        if endpoint.api == Api::Responses && self.way != Way::Http {
            return self.call_over_socket(endpoint, request).await;
        }
        let path = match endpoint.api {
            Api::Messages => "/v1/messages",
            Api::Responses => "/responses",
            Api::ChatCompletions => "/chat/completions",
        };
        let url = format!("{}{path}", endpoint.base_url.trim_end_matches('/'));
        let mut headers = header_map(endpoint)?;
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
        if endpoint.api == Api::Messages {
            headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        }
        let mut body = wire::body(endpoint.api, request);
        if self.strict && body["thinking"]["type"] == "adaptive" {
            headers.insert(
                "anthropic-beta",
                HeaderValue::from_static("thinking-binding-controls-2026-08-01"),
            );
            body["thinking"]["block_binding"] = json!({"prefix_mismatch_behavior": "error"});
        }

        let sent = Instant::now();
        let response = self
            .client
            .post(url)
            .headers(headers)
            .body(body.to_string())
            .send()
            .await
            .map_err(|error| self.broken(error))?;
        let status = response.status().as_u16();
        if status >= 400 {
            let text = response.text().await.unwrap_or_default();
            let text: String = self.scrubber.scrub(&text).chars().take(1500).collect();
            return Err(CallError::from_status(status, text));
        }

        let mut decoder = SseDecoder::default();
        let mut assembler = wire::assembler(endpoint.api);
        let mut stream = response.bytes_stream();
        let (mut first_event, mut first_text, mut cost) = (None, None, None);
        while !assembler.is_finished() {
            let Some(bytes) = stream.next().await else {
                break;
            };
            for data in decoder.push(&bytes.map_err(|error| self.broken(error))?) {
                self.note(&data, &mut cost);
                if first_event.is_none() {
                    first_event = Some(sent.elapsed());
                    self.streaming.notify_waiters();
                }
                if assembler.event(&data)? != Shown::Nothing {
                    first_text.get_or_insert_with(|| sent.elapsed());
                }
                // Copilot ends every stream with a [DONE] line, even where the API has none.
                if assembler.is_finished() {
                    break;
                }
            }
        }
        record(request.model, status, cost.as_ref());
        let reply = assembler.finish(request.model)?;
        self.calls.lock().expect("calls lock").push(Measured {
            model: request.model.to_owned(),
            first_event,
            first_text,
            total: sent.elapsed(),
            cost,
        });
        Ok(reply)
    }
}

fn header_map(endpoint: &Endpoint) -> Result<HeaderMap, CallError> {
    let mut headers = HeaderMap::new();
    for (name, value) in &endpoint.headers {
        let (Ok(name), Ok(mut value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value.expose()),
        ) else {
            return Err(CallError::Failed(format!("unusable header {name}")));
        };
        value.set_sensitive(true);
        headers.insert(name, value);
    }
    Ok(headers)
}

/// Adds what the server charged to a running list, so that the credits stay within their limit.
fn record(model: &str, status: u16, cost: Option<&Value>) {
    let credits = cost
        .and_then(|cost| cost["total_nano_aiu"].as_f64())
        .map(|nano| nano / 1e9);
    let line = json!({"model": model, "status": status, "credits": credits});
    let ledger = OpenOptions::new()
        .create(true)
        .append(true)
        .open("target/charges.jsonl");
    if let Err(error) = ledger.and_then(|mut file| writeln!(file, "{line}")) {
        eprintln!("couldn't record the charge: {error}");
    }
}

fn collect_names(value: &Value, path: String, names: &mut BTreeSet<String>) {
    match value {
        Value::Object(fields) => {
            for (name, value) in fields {
                let path = if path.is_empty() {
                    name.clone()
                } else {
                    format!("{path}.{name}")
                };
                collect_names(value, path, names);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_names(item, format!("{path}[]"), names);
            }
        }
        _ => {
            names.insert(path);
        }
    }
}
