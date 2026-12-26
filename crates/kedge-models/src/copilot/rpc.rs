//! JSON-RPC over the standard input and output of the Copilot runtime.
//!
//! Messages can contain the user's token, so nothing in here can be printed and no message is
//! ever logged.

use std::collections::HashMap;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json, value::RawValue};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout},
};

/// One side of a connection. Everything happens while somebody waits for an answer, which is
/// enough for the few calls that Kedge makes.
pub(super) struct Rpc {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    last_id: u64,
    /// Answers that came while waiting for another one.
    early: HashMap<u64, Result<Box<RawValue>, Refusal>>,
}

/// A call whose answer hasn't been read yet.
#[must_use]
pub(super) struct Sent {
    id: u64,
    method: &'static str,
}

#[derive(Debug)]
pub(super) enum RpcError {
    /// The runtime has ended or closed the connection.
    Closed,
    /// It sent something that isn't JSON-RPC.
    Unreadable,
    Refused(Refusal),
}

/// What the runtime said when it didn't do something.
#[derive(Debug, Deserialize)]
pub(super) struct Refusal {
    pub message: String,
    #[serde(default)]
    data: Value,
}

impl Refusal {
    /// The runtime couldn't reach GitHub.
    pub fn is_about_connection(&self) -> bool {
        self.data["category"] == "connection" || self.message.contains(r#""kind":"network""#)
    }
}

#[derive(Serialize)]
struct Call<'a, P> {
    jsonrpc: &'static str,
    id: u64,
    method: &'a str,
    params: P,
}

#[derive(Deserialize)]
struct Incoming {
    id: Option<Value>,
    method: Option<String>,
    result: Option<Box<RawValue>>,
    error: Option<Refusal>,
}

/// No answer is that large.
const LONGEST: usize = 64 * 1024 * 1024;

impl Rpc {
    pub fn new(input: ChildStdin, output: ChildStdout) -> Self {
        Self {
            input,
            output: BufReader::new(output),
            last_id: 0,
            early: HashMap::new(),
        }
    }

    pub async fn call<T: DeserializeOwned>(
        &mut self,
        method: &'static str,
        params: impl Serialize,
    ) -> Result<T, RpcError> {
        let sent = self.send(method, params).await?;
        self.answer(sent).await
    }

    /// Sends a call without waiting for its answer.
    pub async fn send(
        &mut self,
        method: &'static str,
        params: impl Serialize,
    ) -> Result<Sent, RpcError> {
        self.last_id += 1;
        let id = self.last_id;
        self.write(&Call {
            jsonrpc: "2.0",
            id,
            method,
            params,
        })
        .await?;
        Ok(Sent { id, method })
    }

    pub async fn answer<T: DeserializeOwned>(&mut self, sent: Sent) -> Result<T, RpcError> {
        loop {
            if let Some(answer) = self.early.remove(&sent.id) {
                let answer = answer.map_err(RpcError::Refused)?;
                return serde_json::from_str(answer.get()).map_err(|_| {
                    tracing::warn!(method = sent.method, "unreadable answer");
                    RpcError::Unreadable
                });
            }
            self.receive().await?;
        }
    }

    async fn receive(&mut self) -> Result<(), RpcError> {
        let message = self.read().await?;
        match (message.method, message.id) {
            (Some(method), Some(id)) => {
                let result = no_storage(&method);
                self.write(&json!({"jsonrpc": "2.0", "id": id, "result": result}))
                    .await?;
            }
            (None, Some(id)) => {
                let answer = match (message.error, message.result) {
                    (Some(refusal), _) => Err(refusal),
                    (None, Some(result)) => Ok(result),
                    (None, None) => serde_json::from_str("null")
                        .map(Ok)
                        .map_err(|_| RpcError::Unreadable)?,
                };
                if let Some(id) = id.as_u64() {
                    self.early.insert(id, answer);
                }
            }
            // Kedge needs none of the notifications.
            _ => {}
        }
        Ok(())
    }

    async fn write(&mut self, message: &impl Serialize) -> Result<(), RpcError> {
        let body = serde_json::to_vec(message).map_err(|_| RpcError::Unreadable)?;
        let mut bytes = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
        bytes.extend(body);
        self.input
            .write_all(&bytes)
            .await
            .map_err(|_| RpcError::Closed)?;
        self.input.flush().await.map_err(|_| RpcError::Closed)
    }

    async fn read(&mut self) -> Result<Incoming, RpcError> {
        let mut length = None;
        loop {
            let mut line = String::new();
            let count = self
                .output
                .read_line(&mut line)
                .await
                .map_err(|_| RpcError::Closed)?;
            if count == 0 {
                return Err(RpcError::Closed);
            }
            match line.trim_end().split_once(':') {
                Some((name, value)) if name.eq_ignore_ascii_case("content-length") => {
                    length = value.trim().parse::<usize>().ok();
                }
                Some(_) => {}
                None if line.trim_end().is_empty() => break,
                None => return Err(RpcError::Unreadable),
            }
        }
        let length = length
            .filter(|length| *length <= LONGEST)
            .ok_or(RpcError::Unreadable)?;
        let mut body = vec![0; length];
        self.output
            .read_exact(&mut body)
            .await
            .map_err(|_| RpcError::Closed)?;
        serde_json::from_slice(&body).map_err(|_| RpcError::Unreadable)
    }
}

/// Answers the runtime's requests to store or load files of the session.
///
/// Kedge needs a session only to ask for endpoints. It tells the runtime that the session's files
/// are stored here, and then forgets them. So nothing appears in the user's Copilot history, not
/// even if Kedge is killed.
fn no_storage(method: &str) -> Value {
    match method {
        "sessionFs.exists" => json!({"exists": false}),
        "sessionFs.readdir" | "sessionFs.readdirWithTypes" => json!({"entries": []}),
        "sessionFs.readFile" | "sessionFs.stat" => {
            json!({"content": "", "error": {"code": "ENOENT", "message": "no such file"}})
        }
        _ => Value::Null,
    }
}
