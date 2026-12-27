//! The local connection between host and clients: a named pipe on Windows, a Unix socket
//! elsewhere.
//!
//! Only the current user can open it, and both sides check who the other one is. Other local agent
//! servers were taken over because they trusted whoever connected (CVE-2026-22812,
//! CVE-2026-25253).

use std::{
    io,
    path::Path,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    task,
    time::{Duration, Instant},
};

use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf},
    time::timeout,
};

/// The longest message that a host takes, in bytes. Prompts can have several images. A client
/// has to look before it sends one, because the host doesn't go on listening after a longer one.
pub const LONGEST_REQUEST: usize = 128 * 1024 * 1024;

pub struct Listener(system::Listener);

impl Listener {
    /// Call this only as the owner of the folder's lock. Whatever is in the way then is from an
    /// earlier host.
    pub async fn bind(pipe: &Path) -> io::Result<Listener> {
        system::Listener::bind(pipe).await.map(Listener)
    }

    /// An error is about one client or about a lack of resources. The listener still works.
    pub async fn accept(&mut self) -> io::Result<Stream> {
        self.0.accept().await
    }
}

/// Fails with `NotFound` or `ConnectionRefused` if there's no host.
pub async fn connect(pipe: &Path) -> io::Result<Stream> {
    system::connect(pipe).await
}

trait Both: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Both for T {}

pub struct Stream(Counted<Box<dyn Both>>);

impl Stream {
    /// Anything that carries bytes both ways.
    pub fn new(stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static) -> Stream {
        Self::with_arrivals(stream, Traffic::default())
    }

    /// The same if the bytes come in packets, as with TLS. On a slow line, a single one can take
    /// seconds. So `arrivals` is what [counts](Counted) the bytes below that.
    pub fn with_arrivals(
        stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
        arrivals: Traffic,
    ) -> Stream {
        let inner = Box::new(stream);
        Stream(Counted { inner, arrivals })
    }

    /// When the other side has said something.
    pub fn arrivals(&self) -> Traffic {
        self.0.arrivals.clone()
    }
}

/// When bytes have last moved. A long message over a slow line takes a while, and that doesn't mean
/// that nobody is there.
#[derive(Clone, Debug)]
pub struct Traffic(Arc<(Instant, AtomicU64)>);

impl Default for Traffic {
    fn default() -> Self {
        Self(Arc::new((Instant::now(), AtomicU64::new(0))))
    }
}

impl Traffic {
    pub fn note(&self) {
        let (start, last) = &*self.0;
        let millis = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        last.store(millis, Ordering::Relaxed);
    }

    /// If nothing has moved yet, it's the start of the connection.
    pub fn last(&self) -> Instant {
        let (start, last) = &*self.0;
        *start + Duration::from_millis(last.load(Ordering::Relaxed))
    }
}

/// Notes when something arrives through what's inside.
pub struct Counted<S> {
    pub inner: S,
    pub arrivals: Traffic,
}

impl<S> Counted<S> {
    pub fn new(inner: S) -> Self {
        let arrivals = Traffic::default();
        Self { inner, arrivals }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Counted<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> task::Poll<io::Result<()>> {
        let before = buffer.filled().len();
        let read = Pin::new(&mut self.inner).poll_read(cx, buffer);
        if buffer.filled().len() > before {
            self.arrivals.note();
        }
        read
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Counted<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
        bytes: &[u8],
    ) -> task::Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, bytes)
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
    ) -> task::Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
    ) -> task::Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// How much goes out in one piece, in bytes. Even a very slow line takes that within seconds.
const PIECE: usize = 16 * 1024;

/// Writes a message, however long it takes. It only fails if nothing moves for `patience`. `moved`
/// gets to know about each piece.
pub async fn write_all(
    to: &mut (impl AsyncWrite + Unpin),
    message: &[u8],
    patience: Duration,
    mut moved: impl FnMut(usize),
) -> io::Result<()> {
    let stuck = |_| io::Error::new(io::ErrorKind::TimedOut, "the other side takes nothing");
    for piece in message.chunks(PIECE) {
        timeout(patience, to.write_all(piece))
            .await
            .map_err(stuck)??;
        moved(piece.len());
    }
    Ok(())
}

impl AsyncRead for Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> task::Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buffer)
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
        bytes: &[u8],
    ) -> task::Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, bytes)
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
    ) -> task::Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
    ) -> task::Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

/// Reads messages, one per line.
pub struct Lines<R> {
    reader: BufReader<R>,
    line: Vec<u8>,
    state: LineState,
    longest: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LineState {
    /// Only the start of it is there, or nothing.
    Coming,
    Complete,
    /// Somebody has got it.
    Taken,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    /// A message of more bytes than `longest` is an error, so that nobody can fill the memory.
    pub fn new(reader: R, longest: usize) -> Self {
        Self {
            reader: BufReader::with_capacity(64 * 1024, reader),
            line: Vec::new(),
            state: LineState::Coming,
            longest,
        }
    }

    /// `None` when the other side has closed the connection, even in the middle of a message.
    ///
    /// Safe to use in `select!`: what was read before the call was dropped isn't lost.
    pub async fn next(&mut self) -> io::Result<Option<&[u8]>> {
        if !self.is_there().await? {
            return Ok(None);
        }
        self.state = LineState::Taken;
        Ok(Some(&self.line))
    }

    /// Waits until [`Lines::next`] has something to return, and leaves it there. Returns false when
    /// there won't be anything.
    pub async fn is_there(&mut self) -> io::Result<bool> {
        match self.state {
            LineState::Complete => return Ok(true),
            LineState::Taken => {
                self.state = LineState::Coming;
                self.line.clear();
                // One huge message shouldn't cost memory forever.
                self.line.shrink_to(1024 * 1024);
            }
            LineState::Coming => {}
        }
        let room = self.longest + 1 - self.line.len();
        let mut reader = (&mut self.reader).take(room as u64);
        reader.read_until(b'\n', &mut self.line).await?;
        if self.line.pop_if(|last| *last == b'\n').is_some() {
            self.state = LineState::Complete;
            return Ok(true);
        }
        let is_too_long = self.line.len() > self.longest;
        self.state = LineState::Taken;
        match is_too_long {
            true => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the message is too long",
            )),
            false => Ok(false),
        }
    }
}
#[cfg(windows)]
mod system {
    use std::{
        ffi::{OsStr, OsString},
        io, mem,
        os::windows::io::AsRawHandle,
        path::Path,
    };

    use tokio::{
        net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions},
        time::{Duration, Instant, sleep},
    };

    use super::Stream;
    use crate::windows;

    const ERROR_PIPE_BUSY: i32 = 231;

    /// A host that lets nobody in for this long is stuck.
    const LONGEST_BUSY: Duration = Duration::from_secs(5);

    /// If the pipe of a dead host is still there after this time, it's from another program.
    const LONGEST_CLEANUP: Duration = Duration::from_secs(10);

    pub struct Listener {
        name: OsString,
        user: String,
        /// The instance the next client gets. One is always there, or clients would think that
        /// there's no host.
        waiting: NamedPipeServer,
    }

    impl Listener {
        pub async fn bind(name: &Path) -> io::Result<Listener> {
            let user = windows::user()?;
            let name = name.as_os_str().to_owned();
            let start = Instant::now();
            loop {
                match create(&name, &user, true) {
                    Ok(waiting) => {
                        return Ok(Listener {
                            name,
                            user,
                            waiting,
                        });
                    }
                    // If a host is killed, Windows needs a moment to clean up, and so do its
                    // clients.
                    Err(error)
                        if error.kind() == io::ErrorKind::PermissionDenied
                            && start.elapsed() < LONGEST_CLEANUP =>
                    {
                        sleep(Duration::from_millis(10)).await;
                    }
                    Err(error) => return Err(error),
                }
            }
        }

        pub async fn accept(&mut self) -> io::Result<Stream> {
            let connected = self.waiting.connect().await;
            // Also after an error, because then this instance is used up.
            let next = create(&self.name, &self.user, false)?;
            let current = mem::replace(&mut self.waiting, next);
            connected.map(|()| Stream::new(current))
        }
    }

    /// Being first means that nobody can have put a pipe of their own in the way.
    fn create(name: &OsStr, user: &str, first: bool) -> io::Result<NamedPipeServer> {
        let mut options = ServerOptions::new();
        options.first_pipe_instance(first);
        windows::create_pipe(user, &options, name)
    }

    pub async fn connect(name: &Path) -> io::Result<Stream> {
        let start = Instant::now();
        loop {
            match ClientOptions::new().open(name) {
                Ok(pipe) => {
                    if windows::owner(pipe.as_raw_handle())? != windows::user()? {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "the pipe of the Kedge host belongs to someone else",
                        ));
                    }
                    return Ok(Stream::new(pipe));
                }
                // The host is there, but someone else was faster.
                Err(error)
                    if error.raw_os_error() == Some(ERROR_PIPE_BUSY)
                        && start.elapsed() < LONGEST_BUSY =>
                {
                    sleep(Duration::from_millis(2)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[tokio::test(start_paused = true)]
        async fn the_pipe_of_another_program_is_not_replaced() {
            let name = format!(r"\\.\pipe\kedge-test-{}", uuid::Uuid::now_v7());
            let theirs = ServerOptions::new().create(&name).unwrap();
            let name = Path::new(&name);

            assert!(Listener::bind(name).await.is_err());

            // But the one of a dead host goes away.
            let bind = tokio::spawn({
                let name = name.to_owned();
                async move { Listener::bind(&name).await }
            });
            sleep(Duration::from_secs(1)).await;
            assert!(!bind.is_finished());
            drop(theirs);
            assert!(bind.await.unwrap().is_ok());
        }

        #[tokio::test]
        async fn nobody_else_is_in_the_access_list() {
            let name = format!(r"\\.\pipe\kedge-test-{}", uuid::Uuid::now_v7());
            let _listener = Listener::bind(Path::new(&name)).await.unwrap();
            // `icacls` can't read pipes, but .NET can. It has a text form for all of this at once, but
            // that has other names for some users, such as the administrator who runs the tests in CI.
            let script = format!(
                "$ErrorActionPreference = 'Stop'; \
                 $pipe = [IO.Pipes.NamedPipeClientStream]::new('.', '{}', 'InOut'); \
                 $pipe.Connect(5000); \
                 $id = [Security.Principal.SecurityIdentifier]; \
                 $access = $pipe.GetAccessControl(); \
                 $access.GetOwner($id).Value; \
                 $access.GetAccessRules($true, $true, $id) | \
                 ForEach-Object {{ \"$($_.AccessControlType) $($_.IdentityReference.Value)\" }}",
                &name[r"\\.\pipe\".len()..]
            );
            let output = tokio::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .output()
                .await
                .unwrap();
            let access = String::from_utf8_lossy(&output.stdout);
            let user = windows::user().unwrap();

            let lines = access.lines().map(str::trim).collect::<Vec<_>>();
            assert_eq!(lines, [user.clone(), format!("Allow {user}")]);
        }
    }
}

#[cfg(unix)]
mod system {
    use std::{fs, io, os::unix::fs::PermissionsExt, path::Path};

    use tokio::net::{UnixListener, UnixStream};

    use super::Stream;

    pub struct Listener(UnixListener);

    impl Listener {
        pub async fn bind(path: &Path) -> io::Result<Listener> {
            // The caller owns the folder, so this belonged to a host that's gone.
            match fs::remove_file(path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            let listener = UnixListener::bind(path).map_err(|error| match error.kind() {
                io::ErrorKind::InvalidInput => io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "the path {} is too long for a socket. Set KEDGE_PIPE to a shorter one",
                        path.display()
                    ),
                ),
                _ => error,
            })?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
            Ok(Listener(listener))
        }

        pub async fn accept(&mut self) -> io::Result<Stream> {
            let (stream, _) = self.0.accept().await?;
            check(&stream, "a client")?;
            Ok(Stream::new(stream))
        }
    }

    pub async fn connect(path: &Path) -> io::Result<Stream> {
        let stream = UnixStream::connect(path).await?;
        check(&stream, "the Kedge host")?;
        Ok(Stream::new(stream))
    }

    /// The system says who's on the other side, whatever the access rights of the file are.
    fn check(stream: &UnixStream, who: &str) -> io::Result<()> {
        if stream.peer_cred()?.uid() == rustix::process::geteuid().as_raw() {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{who} belongs to another user"),
        ))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[tokio::test]
        async fn only_the_owner_can_open_the_socket_and_a_dead_one_is_replaced() {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("host.sock");
            drop(Listener::bind(&path).await.unwrap());
            assert!(path.exists(), "a killed host leaves its socket behind");

            let mut listener = Listener::bind(&path).await.unwrap();
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let (accepted, connected) = tokio::join!(listener.accept(), connect(&path));
            assert!(accepted.is_ok() && connected.is_ok());
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;

    use super::*;

    #[tokio::test]
    async fn messages_of_any_size_get_through_both_ways() {
        let folder = tempfile::tempdir().unwrap();
        let place = crate::place::Place::new(folder.path()).unwrap();
        let mut listener = Listener::bind(&place.pipe).await.unwrap();
        let echo = tokio::spawn(async move {
            // Two clients one after the other, so that a second instance is needed.
            for _ in 0..2 {
                let (read, mut write) = tokio::io::split(listener.accept().await.unwrap());
                let mut lines = Lines::new(read, 10_000_000);
                while let Some(line) = lines.next().await.unwrap() {
                    let mut line = line.to_vec();
                    line.push(b'\n');
                    write.write_all(&line).await.unwrap();
                }
            }
        });

        for _ in 0..2 {
            let (read, mut write) = tokio::io::split(connect(&place.pipe).await.unwrap());
            let mut lines = Lines::new(read, 10_000_000);
            for size in [0, 1, 70_000, 3_000_000] {
                let message = vec![b'x'; size];
                let sent = async {
                    write.write_all(&message).await.unwrap();
                    write.write_all(b"\n").await.unwrap();
                };
                let (received, ()) = tokio::join!(lines.next(), sent);
                assert_eq!(received.unwrap(), Some(&message[..]), "{size} bytes");
            }
        }
        echo.await.unwrap();
    }

    #[tokio::test]
    async fn a_message_that_never_ends_is_an_error() {
        let mut lines = Lines::new(&b"0123456789\nshort\n"[..], 9);
        assert!(lines.next().await.is_err());

        let mut lines = Lines::new(&b"012345678\nhalf a mess"[..], 9 + 2);
        assert_eq!(lines.next().await.unwrap(), Some(&b"012345678"[..]));
        assert_eq!(lines.next().await.unwrap(), None);
    }
}
