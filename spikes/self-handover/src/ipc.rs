//! JSON lines over a named pipe, or over a socket on Linux.

use std::io;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines, ReadHalf,
};
use tokio::sync::mpsc;

#[cfg(windows)]
mod system {
    use std::io;

    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };

    const ERROR_PIPE_BUSY: i32 = 231;

    pub struct Listener {
        name: String,
        /// The instance the next client will get. One is always waiting, or clients would find no pipe at all.
        waiting: NamedPipeServer,
    }

    impl Listener {
        /// Fails while another process serves this name. A killed host's name is free at once, even if a client
        /// still holds its end (checked in `facts`).
        pub fn bind(name: &str) -> io::Result<Listener> {
            let waiting = ServerOptions::new()
                .first_pipe_instance(true)
                .create(name)?;
            Ok(Listener {
                name: name.into(),
                waiting,
            })
        }

        pub async fn next(&mut self) -> io::Result<NamedPipeServer> {
            loop {
                let connected = self.waiting.connect().await;
                let next = ServerOptions::new().create(&self.name)?;
                let current = std::mem::replace(&mut self.waiting, next);
                match connected {
                    Ok(()) => return Ok(current),
                    // A client that gives up while connecting must not take the host down.
                    Err(error) => eprintln!("a client left while connecting: {error}"),
                }
            }
        }
    }

    /// Returns nothing if the host is there but has no free instance at this moment.
    pub async fn connect(name: &str) -> io::Result<Option<NamedPipeClient>> {
        match ClientOptions::new().open(name) {
            Ok(pipe) => Ok(Some(pipe)),
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::io;

    use tokio::net::{UnixListener, UnixStream};

    pub struct Listener(UnixListener);

    impl Listener {
        /// Only called by the owner of the lock file. So a socket that's already there belongs to nobody.
        pub fn bind(name: &str) -> io::Result<Listener> {
            match std::fs::remove_file(name) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => UnixListener::bind(name).map(Listener),
            }
        }

        pub async fn next(&mut self) -> io::Result<UnixStream> {
            Ok(self.0.accept().await?.0)
        }
    }

    pub async fn connect(name: &str) -> io::Result<Option<UnixStream>> {
        UnixStream::connect(name).await.map(Some)
    }
}

pub struct Listener(system::Listener);

impl Listener {
    pub fn bind(name: &str) -> io::Result<Listener> {
        system::Listener::bind(name).map(Listener)
    }

    pub async fn accept(&mut self) -> io::Result<(Incoming, Outgoing)> {
        self.0.next().await.map(talk)
    }
}

pub async fn connect(name: &str) -> io::Result<(Incoming, Outgoing)> {
    loop {
        if let Some(stream) = system::connect(name).await? {
            return Ok(talk(stream));
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}
trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

pub struct Incoming(Lines<BufReader<ReadHalf<Box<dyn Stream>>>>);

impl Incoming {
    /// The next message, or nothing once the other side is gone. Safe to use in `select!`.
    pub async fn next<T: DeserializeOwned>(&mut self) -> Option<T> {
        loop {
            let line = self.0.next_line().await.ok()??;
            match serde_json::from_str(&line) {
                Ok(message) => return Some(message),
                // Versions differ. One that doesn't know a message ignores it.
                Err(error) => eprintln!("ignored a message: {error}"),
            }
        }
    }
}

#[derive(Clone)]
pub struct Outgoing(mpsc::UnboundedSender<String>);

impl Outgoing {
    /// Queues a message. Whether it arrived is only known from an answer.
    pub fn send(&self, message: &impl Serialize) {
        if let Ok(line) = serde_json::to_string(message) {
            let _ = self.0.send(line);
        }
    }
}

fn talk(stream: impl Stream + 'static) -> (Incoming, Outgoing) {
    let stream: Box<dyn Stream> = Box::new(stream);
    let (read, mut write) = tokio::io::split(stream);
    let (sender, mut queue) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Some(mut line) = queue.recv().await {
            line.push('\n');
            if write.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });
    (Incoming(BufReader::new(read).lines()), Outgoing(sender))
}
