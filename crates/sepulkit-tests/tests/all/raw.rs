//! A client that writes its messages by hand, for what the usual one would never send.

use std::{collections::VecDeque, time::Duration};

use sepulkit_link::pipe::{self, Lines, Stream};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncWriteExt, ReadHalf, WriteHalf, split},
    time::timeout,
};
use uuid::Uuid;

use crate::rig::{Rig, eventually};

pub struct Raw {
    lines: Lines<ReadHalf<Stream>>,
    write: WriteHalf<Stream>,
    /// What came while waiting for something else.
    pub missed: VecDeque<Value>,
    requests: u64,
    pub name: String,
}

impl Raw {
    pub async fn connect(rig: &Rig) -> Self {
        let connect = || async { pipe::connect(&rig.place.pipe).await.ok() };
        Self::over(eventually("a connection", connect).await)
    }

    pub fn over(stream: Stream) -> Self {
        let (read, write) = split(stream);
        Self {
            lines: Lines::new(read, usize::MAX / 2),
            write,
            missed: VecDeque::new(),
            requests: 0,
            name: Uuid::now_v7().to_string(),
        }
    }

    pub async fn send(&mut self, message: &str) {
        let line = format!("{message}\n");
        self.write.write_all(line.as_bytes()).await.unwrap();
        self.write.flush().await.unwrap();
    }

    /// `None` when the host has closed the connection.
    pub async fn next(&mut self) -> Option<Value> {
        let line = timeout(Duration::from_secs(60), self.lines.next()).await;
        let line = line.expect("the host says nothing").ok()??;
        Some(serde_json::from_slice(line).unwrap())
    }

    pub async fn until(&mut self, what: &str, is_it: impl Fn(&Value) -> bool) -> Value {
        if let Some(index) = self.missed.iter().position(&is_it) {
            return self.missed.remove(index).unwrap();
        }
        loop {
            let message = self.next().await;
            let message = message.unwrap_or_else(|| panic!("the connection ended before {what}"));
            if is_it(&message) {
                return message;
            }
            self.missed.push_back(message);
        }
    }

    pub async fn notify(&mut self, method: &str, params: Value) {
        let message = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        self.send(&message.to_string()).await;
    }

    /// Returns the whole answer.
    pub async fn request(&mut self, method: &str, params: Value) -> Value {
        self.requests += 1;
        let id = self.requests;
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.send(&message.to_string()).await;
        self.until(method, |message| message["id"] == id).await
    }

    pub async fn hello(&mut self, channels: &[&str]) -> Value {
        let params = json!({
            "channel": "ahp-root://",
            "protocolVersions": ["1.1.0"],
            "clientId": self.name,
            "initialSubscriptions": channels,
        });
        let answer = self.request("initialize", params).await;
        assert!(answer["error"].is_null(), "{answer}");
        answer["result"].clone()
    }

    pub async fn come_back(&mut self, seen: u64, channels: &[&str]) -> Value {
        let params = json!({
            "channel": "ahp-root://",
            "clientId": self.name,
            "lastSeenServerSeq": seen,
            "subscriptions": channels,
        });
        self.request("reconnect", params).await["result"].clone()
    }
}
