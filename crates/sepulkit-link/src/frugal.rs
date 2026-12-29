//! What to do when a computer has no memory left for its sockets.

use std::{
    io,
    pin::Pin,
    task::{Context, Poll, ready},
    time::Duration,
};

use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    time::{Sleep, sleep},
};

use crate::often::Often;

/// If a Mac has taken a part of what it should send and has no memory for the rest, it only says
/// that it has none. So nobody knows how much is on its way, and sending it once more would garble
/// the message. But it takes this much as a whole or not at all (`SO_SNDLOWAT`). Others always say
/// how much they've taken.
const MOST: Option<usize> = if cfg!(target_vendor = "apple") {
    Some(2 * 1024)
} else {
    None
};

/// A Mac still finds room for this much when it hasn't got any for a kilobyte.
const SHORT: usize = 128;

/// How long to wait when there's no room at all.
const PAUSE: Duration = Duration::from_millis(10);

/// `WSAENOBUFS`
#[cfg(windows)]
const SHORTAGE: i32 = 10_055;
#[cfg(unix)]
const SHORTAGE: i32 = rustix::io::Errno::NOBUFS.raw_os_error();

/// A socket that still works when others have used up the memory.
///
/// All sockets of a computer share some memory, and what nobody reads stays in there. On a Mac with
/// 7 GB, 64 MB have used it up. After that, sending fails, although there's nothing wrong with the
/// connection. Whoever gives it up and comes back with the same message is in the same place again.
/// So this goes on in short pieces.
pub struct Frugal<S> {
    inner: S,
    /// Nothing is sent before this is over.
    pause: Option<Pin<Box<Sleep>>>,
}

impl<S> Frugal<S> {
    pub fn new(inner: S) -> Self {
        Self { inner, pause: None }
    }
}

fn tell() {
    static SHORTAGES: Often<()> = Often::new();
    if let Some(times) = SHORTAGES.note(()) {
        tracing::warn!(
            times,
            "the system has no memory left for its sockets, so messages go out in short pieces"
        );
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Frugal<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let mut count = MOST.unwrap_or(bytes.len()).min(bytes.len());
        loop {
            if let Some(pause) = &mut self.pause {
                ready!(pause.as_mut().poll(cx));
                self.pause = None;
            }
            let written = Pin::new(&mut self.inner).poll_write(cx, &bytes[..count]);
            match written {
                Poll::Ready(Err(error)) if error.raw_os_error() == Some(SHORTAGE) => {
                    tell();
                    if count > SHORT {
                        count = SHORT;
                    } else {
                        self.pause = Some(Box::pin(sleep(PAUSE)));
                    }
                }
                written => return written,
            }
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Frugal<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buffer)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

    use super::*;

    /// A socket of a computer that has no memory left. Sometimes there isn't even any for something
    /// short.
    struct Refusing {
        socket: DuplexStream,
        writes: usize,
        longest: usize,
    }

    impl AsyncWrite for Refusing {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.writes += 1;
            self.longest = self.longest.max(bytes.len());
            if bytes.len() > SHORT || self.writes.is_multiple_of(5) {
                #[cfg(windows)]
                let shortage = 10_055;
                #[cfg(target_os = "macos")]
                let shortage = 55;
                #[cfg(target_os = "linux")]
                let shortage = 105;
                return Poll::Ready(Err(io::Error::from_raw_os_error(shortage)));
            }
            Pin::new(&mut self.socket).poll_write(cx, bytes)
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.socket).poll_flush(cx)
        }

        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.socket).poll_shutdown(cx)
        }
    }

    #[tokio::test]
    async fn a_message_arrives_although_the_memory_is_used_up() {
        let (near, mut far) = duplex(1_000);
        let mut near = Frugal::new(Refusing {
            socket: near,
            writes: 0,
            longest: 0,
        });
        let message: Vec<u8> = (0..20_000_u32).map(|count| (count % 251) as u8).collect();
        let sent = async {
            near.write_all(&message).await.unwrap();
            near.shutdown().await.unwrap();
            near.inner.longest
        };
        let mut received = Vec::new();
        let (longest, read) = tokio::join!(sent, far.read_to_end(&mut received));
        read.unwrap();
        assert_eq!(received, message);
        assert_eq!(longest, MOST.unwrap_or(message.len()));
    }
}
