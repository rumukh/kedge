//! Responses over WebSocket: the same requests and events as over HTTP, on one open connection.

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::agent::Endpoint;
use crate::wire::CallError;

pub struct Socket {
    stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
    /// The last finished reply, and all input up to and including it. The server still knows both.
    known: Option<(String, Vec<Value>)>,
}

impl Socket {
    pub async fn open(endpoint: &Endpoint) -> Result<Self, CallError> {
        let base = endpoint.base_url.trim_end_matches('/');
        let url = format!("{}/responses", base.replacen("https://", "wss://", 1));
        let mut request = url
            .into_client_request()
            .map_err(|_| CallError::Failed("unusable address".into()))?;
        for (name, value) in &endpoint.headers {
            let (Ok(name), Ok(mut value)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value.expose()),
            ) else {
                return Err(CallError::Failed(format!("unusable header {name}")));
            };
            value.set_sensitive(true);
            request.headers_mut().insert(name, value);
        }
        match tokio_tungstenite::connect_async(request).await {
            Ok((stream, _)) => Ok(Self {
                stream,
                known: None,
            }),
            Err(Error::Http(response)) => {
                let body = response.body().as_deref().unwrap_or_default();
                Err(CallError::from_status(
                    response.status().as_u16(),
                    String::from_utf8_lossy(body).into_owned(),
                ))
            }
            // The text of other errors could contain parts of the request.
            Err(_) => Err(CallError::Broken("couldn't open the WebSocket".into())),
        }
    }

    /// Sends a request. With `only_new`, leaves out everything the server still knows.
    pub async fn send(&mut self, mut body: Value, only_new: bool) -> Result<(), CallError> {
        let input = body["input"].as_array().cloned().unwrap_or_default();
        if let Some(fields) = body.as_object_mut() {
            fields.remove("stream");
        }
        body["type"] = "response.create".into();
        if only_new
            && let Some((id, known)) = &self.known
            && input.starts_with(known)
        {
            body["previous_response_id"] = json!(id);
            body["input"] = json!(input[known.len()..]);
        }
        self.known = Some((String::new(), input));
        self.stream
            .send(Message::text(body.to_string()))
            .await
            .map_err(|_| CallError::Broken("couldn't send over the WebSocket".into()))
    }

    /// The next event as JSON text.
    pub async fn next(&mut self) -> Result<String, CallError> {
        loop {
            match self.stream.next().await {
                Some(Ok(Message::Text(text))) => return Ok(text.to_string()),
                Some(Ok(Message::Close(_))) | None => {
                    return Err(CallError::Broken("the server closed the WebSocket".into()));
                }
                Some(Ok(_)) => {}
                Some(Err(_)) => return Err(CallError::Broken("the WebSocket broke".into())),
            }
        }
    }

    /// Remembers a finished reply, so that the next request can build on it.
    pub fn finished(&mut self, id: &str, output: &[Value]) {
        if let Some((known_id, known)) = &mut self.known {
            id.clone_into(known_id);
            known.extend_from_slice(output);
        }
    }
}
