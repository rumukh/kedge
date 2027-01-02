//! A client that writes its messages by hand, for what the usual one would never send.

use std::{collections::VecDeque, fs, io, time::Duration};

use sepulkit_link::pipe::{self, Lines, Stream};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf, split},
    net::TcpStream,
    time::timeout,
};
use uuid::Uuid;

use crate::rig::{Rig, eventually, in_time};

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

/// The same for the WebSocket, where programs come in that aren't from Sepulkit. The ID of a request is its method.
pub struct Web {
    pub stream: TcpStream,
    pub heard: Vec<u8>,
}

impl Web {
    /// The port has to be in the settings of the host.
    pub async fn connect(rig: &Rig, port: u16) -> Self {
        let connect = || async { TcpStream::connect(("127.0.0.1", port)).await.ok() };
        let mut web = Self {
            stream: eventually("the WebSocket", connect).await,
            heard: Vec::new(),
        };
        let key = fs::read_to_string(rig.place.folder.join("websocket-key")).unwrap();
        let number = format!("{}==", "A".repeat(22));
        let knock = format!(
            "GET /?key={key} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: Upgrade\r\n\
             Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {number}\r\n\r\n"
        );
        web.stream.write_all(knock.as_bytes()).await.unwrap();
        // Before that, nobody may say anything.
        web.until("the way in", |it| it.heard.ends_with(b"\r\n\r\n"))
            .await;
        let hello = json!({
            "channel": "ahp-root://",
            "protocolVersions": ["1.1.0"],
            "clientId": "a test",
        });
        web.request("initialize", hello).await;
        web
    }

    async fn until(&mut self, what: &str, is_it: impl Fn(&Self) -> bool) {
        while !is_it(self) {
            let more = in_time(what, self.stream.read_buf(&mut self.heard)).await;
            assert_ne!(more.unwrap(), 0, "{}", self.text());
        }
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.heard).into_owned()
    }

    pub fn has_answer(&self, method: &str) -> bool {
        self.text().contains(&format!(r#""id":"{method}""#))
    }

    /// Doesn't wait for the answer.
    pub async fn send(&mut self, method: &str, params: Value) -> io::Result<()> {
        let message = json!({ "jsonrpc": "2.0", "id": method, "method": method, "params": params });
        // This kind of length is for longer ones, and a mask of zeros changes nothing.
        let text = format!("{:<200}", message.to_string());
        let length = u16::try_from(text.len()).unwrap().to_be_bytes();
        let frame = [&[0x81, 0x80 | 126], &length[..], &[0; 4], text.as_bytes()].concat();
        self.stream.write_all(&frame).await
    }

    pub async fn request(&mut self, method: &str, params: Value) {
        self.send(method, params).await.unwrap();
        self.until(method, |it| it.has_answer(method)).await;
    }
}
