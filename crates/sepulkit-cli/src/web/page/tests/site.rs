//! A site for tests that does what strangers could do. The tests of the whole of Sepulkit use it, too.

use std::{
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
};

pub struct Site {
    pub address: String,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Site {
    /// `answer` gets the path of each request, and says something on the connection.
    pub fn new(
        answer: impl Fn(&str, &mut TcpStream) -> io::Result<()> + Send + Sync + 'static,
    ) -> Self {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", server.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (answer, heard) = (Arc::new(answer), asked.clone());
        thread::spawn(move || {
            for stream in server.incoming() {
                let (answer, heard) = (answer.clone(), heard.clone());
                thread::spawn(move || {
                    let mut stream = stream.unwrap();
                    let Some(request) = read(&mut stream) else {
                        return;
                    };
                    let path = request.split(' ').nth(1).unwrap().to_owned();
                    heard.lock().unwrap().push(request);
                    // It fails if the other side has had enough.
                    let _ = answer(&path, &mut stream);
                });
            }
        });
        Self { address, asked }
    }

    /// Every request so far, with all of its headers.
    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

fn read(stream: &mut TcpStream) -> Option<String> {
    let mut request = Vec::new();
    let mut piece = [0; 1024];
    while !request.ends_with(b"\r\n\r\n") {
        match stream.read(&mut piece) {
            Ok(count) if count > 0 => request.extend_from_slice(&piece[..count]),
            _ => return None,
        }
    }
    String::from_utf8(request).ok()
}

/// `head` has the status and the headers.
pub fn say(stream: &mut TcpStream, head: &str, body: &[u8]) -> io::Result<()> {
    let size = body.len();
    let head = format!("HTTP/1.1 {head}\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)
}
