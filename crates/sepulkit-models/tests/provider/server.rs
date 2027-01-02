//! A server that gives prepared answers and keeps what it was sent.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    select,
    sync::{
        Notify,
        mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    },
};

use super::logs;

pub struct Server {
    pub url: String,
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    requests: Mutex<Vec<Request>>,
    answers: Mutex<VecDeque<Answer>>,
    client_gone: Notify,
}

#[derive(Clone)]
pub struct Request {
    pub path: String,
    headers: String,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.lines().find_map(|line| {
            let (found, value) = line.split_once(": ")?;
            found.eq_ignore_ascii_case(name).then_some(value)
        })
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

pub struct Answer {
    status: u16,
    headers: String,
    steps: Vec<Step>,
}

enum Step {
    Send(Vec<u8>),
    /// Whatever the test says, until its sender is gone. Nothing ends the connection in the middle.
    Live(UnboundedReceiver<String>),
    /// Says nothing more until the client gives up.
    Silence,
    /// Ends the connection in the middle of the answer.
    Break,
}

impl Answer {
    pub fn new(status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: format!("content-type: {content_type}\r\n"),
            steps: vec![Step::Send(body.into())],
        }
    }

    /// A stream, sent in small pieces.
    pub fn stream(events: &str) -> Self {
        let pieces = events.as_bytes().chunks(997);
        Self {
            steps: pieces.map(|piece| Step::Send(piece.to_vec())).collect(),
            ..Self::new(200, "text/event-stream", "")
        }
    }

    /// A stream that the test sends while somebody reads it. It ends when the sender is gone.
    pub fn live() -> (UnboundedSender<String>, Self) {
        let (sender, pieces) = unbounded_channel();
        let answer = Self {
            steps: vec![Step::Live(pieces)],
            ..Self::new(200, "text/event-stream", "")
        };
        (sender, answer)
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers += &format!("{name}: {value}\r\n");
        self
    }

    pub fn then_silence(mut self) -> Self {
        self.steps.push(Step::Silence);
        self
    }

    pub fn then_break(mut self) -> Self {
        self.steps.push(Step::Break);
        self
    }

    /// The server takes the request and never answers.
    pub fn nothing() -> Self {
        Self {
            status: 0,
            headers: String::new(),
            steps: Vec::new(),
        }
    }
}

impl Server {
    pub async fn start(answers: impl IntoIterator<Item = Answer>) -> Self {
        logs::watch();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let shared = Arc::new(Shared {
            answers: Mutex::new(answers.into_iter().collect()),
            ..Shared::default()
        });
        tokio::spawn({
            let shared = shared.clone();
            async move {
                while let Ok((client, _)) = listener.accept().await {
                    tokio::spawn(serve(client, shared.clone()));
                }
            }
        });
        Self { url, shared }
    }

    pub fn requests(&self) -> Vec<Request> {
        self.shared.requests.lock().unwrap().clone()
    }

    /// Waits until a client has closed its connection during [`Answer::then_silence`] or
    /// [`Answer::live`].
    pub async fn client_gone(&self) {
        let gone = self.shared.client_gone.notified();
        tokio::time::timeout(Duration::from_secs(20), gone)
            .await
            .expect("the client is still there");
    }
}

async fn serve(mut client: TcpStream, shared: Arc<Shared>) {
    let mut received = Vec::new();
    let head = loop {
        if client.read_buf(&mut received).await.unwrap_or(0) == 0 {
            return;
        }
        if let Some(end) = received.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
            break String::from_utf8(received.drain(..end + 4).collect()).unwrap();
        }
    };
    let (first, headers) = head.split_once("\r\n").unwrap();
    let request = Request {
        path: first.split(' ').nth(1).unwrap().to_owned(),
        headers: headers.to_owned(),
        body: Vec::new(),
    };
    let length = request.header("content-length");
    let length: usize = length.map_or(0, |length| length.parse().unwrap());
    while received.len() < length {
        client.read_buf(&mut received).await.unwrap();
    }
    shared.requests.lock().unwrap().push(Request {
        body: received,
        ..request
    });
    let answer = shared.answers.lock().unwrap().pop_front();
    let answer = answer.expect("a request too many");
    if answer.status == 0 {
        return wait_for_end(&mut client, &shared).await;
    }
    let head = format!(
        "HTTP/1.1 {} X\r\n{}transfer-encoding: chunked\r\nconnection: close\r\n\r\n",
        answer.status, answer.headers
    );
    client.write_all(head.as_bytes()).await.unwrap();
    for step in answer.steps {
        match step {
            Step::Send(bytes) if bytes.is_empty() => {}
            // Fails if the client has seen enough.
            Step::Send(bytes) => {
                if client.write_all(&chunk(&bytes)).await.is_err() {
                    return;
                }
            }
            Step::Live(mut pieces) => loop {
                let piece = select! {
                    piece = pieces.recv() => piece,
                    () = wait_for_end(&mut client, &shared) => return,
                };
                let Some(piece) = piece else { break };
                if piece.is_empty() {
                    return;
                }
                if client.write_all(&chunk(piece.as_bytes())).await.is_err() {
                    return;
                }
            },
            Step::Silence => return wait_for_end(&mut client, &shared).await,
            Step::Break => return,
        }
    }
    let _ = client.write_all(b"0\r\n\r\n").await;
}

fn chunk(bytes: &[u8]) -> Vec<u8> {
    let start = format!("{:x}\r\n", bytes.len());
    [start.as_bytes(), bytes, b"\r\n"].concat()
}

async fn wait_for_end(client: &mut TcpStream, shared: &Shared) {
    while client.read(&mut [0; 64]).await.unwrap_or(0) > 0 {}
    shared.client_gone.notify_one();
}
