//! The local connection between host and clients: a named pipe on Windows, a Unix socket
//! elsewhere.
//!
//! Only the current user can open it, and both sides check who the other one is. Other local agent
//! servers were taken over because they trusted whoever connected (CVE-2026-22812,
//! CVE-2026-25253).

use std::{
    io,
    path::Path,
    pin::{Pin, pin},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    task,
    time::{Duration, Instant},
};

use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf},
    time::timeout_at,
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

/// Fails with `NotFound` or `ConnectionRefused` if there's no host, also if it dies in this moment, and on Windows and
/// Linux with `TimedOut` if it's there but lets nobody in.
pub async fn connect(pipe: &Path) -> io::Result<Stream> {
    system::connect(pipe).await
}

/// On Windows, a listener or a stream that's dropped only closes once the runtime has heard that
/// nobody waits for it any more. That's so when this is ready. Without it, the other side notices
/// nothing if the runtime ends right after that, and nobody else can have the name.
pub async fn settle() {
    if cfg!(windows) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

trait Both: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Both for T {}

pub struct Stream(Counted<Box<dyn Both>>);

impl Stream {
    /// Anything that carries bytes both ways.
    pub fn new(stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static) -> Stream {
        Self::with_traffic(stream, Traffic::default())
    }

    /// The same if the bytes come in packets, as with TLS. On a slow line, a single one can take
    /// seconds. So `traffic` is what [counts](Counted) the bytes below that.
    pub fn with_traffic(
        stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
        traffic: Traffic,
    ) -> Stream {
        let inner = Box::new(stream);
        Stream(Counted { inner, traffic })
    }

    pub fn traffic(&self) -> Traffic {
        self.0.traffic.clone()
    }
}

/// When bytes have last moved through a connection. A long message over a slow line takes a while,
/// and that doesn't mean that nobody is there.
#[derive(Clone, Debug, Default)]
pub struct Traffic {
    pub arrivals: Moment,
    /// What has left this program. The system still keeps some of it for a while.
    pub departures: Moment,
}

impl Traffic {
    /// The last sign that somebody is there.
    pub fn last(&self) -> Instant {
        self.arrivals.last().max(self.departures.last())
    }
}

/// The clock that tests can stop.
fn now() -> Instant {
    tokio::time::Instant::now().into_std()
}

/// If nothing has happened yet, it's when this was made.
#[derive(Clone, Debug)]
pub struct Moment(Arc<(Instant, AtomicU64)>);

impl Default for Moment {
    fn default() -> Self {
        Self(Arc::new((now(), AtomicU64::new(0))))
    }
}

impl Moment {
    pub fn note(&self) {
        let (start, last) = &*self.0;
        let time = now().saturating_duration_since(*start);
        let millis = u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
        last.store(millis, Ordering::Relaxed);
    }

    pub fn last(&self) -> Instant {
        let (start, last) = &*self.0;
        *start + Duration::from_millis(last.load(Ordering::Relaxed))
    }
}

/// Notes when something moves through what's inside.
pub struct Counted<S> {
    pub inner: S,
    pub traffic: Traffic,
}

impl<S> Counted<S> {
    pub fn new(inner: S) -> Self {
        let traffic = Traffic::default();
        Self { inner, traffic }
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
            self.traffic.arrivals.note();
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
        let written = Pin::new(&mut self.inner).poll_write(cx, bytes);
        if matches!(written, task::Poll::Ready(Ok(1..))) {
            self.traffic.departures.note();
        }
        written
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

/// How much goes out in one piece, in bytes.
const PIECE: usize = 16 * 1024;

/// Waits until this has written something, however long that takes. It only fails without a sign of
/// life for `patience`, and `last` says when there was one.
///
/// If the other side is on the same computer, that's when something has [left](Traffic::departures).
/// But the system says that there's room for more only when a third of its buffer is empty, and on a
/// very slow line, that can take a minute. So if there's a network in between, whatever arrives has
/// to count, too, see [`Traffic::last`].
pub async fn while_moving<T>(
    write: impl Future<Output = io::Result<T>>,
    last: impl Fn() -> Instant,
    patience: Duration,
) -> io::Result<T> {
    let mut write = pin!(write);
    let mut until = now() + patience;
    loop {
        if let Ok(done) = timeout_at(until.into(), &mut write).await {
            return done;
        }
        let next = last() + patience;
        if next <= until {
            let problem = "the other side takes nothing";
            return Err(io::Error::new(io::ErrorKind::TimedOut, problem));
        }
        until = next;
    }
}

/// Writes a message like [`while_moving`]. `moved` gets to know about each piece.
pub async fn write_all(
    to: &mut (impl AsyncWrite + Unpin),
    message: &[u8],
    last: impl Fn() -> Instant,
    patience: Duration,
    mut moved: impl FnMut(usize),
) -> io::Result<()> {
    for piece in message.chunks(PIECE) {
        while_moving(to.write_all(piece), &last, patience).await?;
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

    /// Ignores what still comes, until the other side has closed the connection.
    pub async fn skip_rest(&mut self) {
        let _ = tokio::io::copy_buf(&mut self.reader, &mut tokio::io::sink()).await;
    }
}
#[cfg(windows)]
pub(crate) mod system {
    use std::{
        ffi::{OsStr, OsString},
        io, mem,
        os::windows::io::AsRawHandle,
        path::Path,
    };

    use tokio::{
        net::windows::named_pipe::{
            ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
        },
        time::{Duration, Instant, sleep},
    };

    use super::Stream;
    use crate::windows;

    const ERROR_PIPE_BUSY: i32 = 231;

    /// A host that lets nobody in for this long is stuck.
    const LONGEST_BUSY: Duration = Duration::from_secs(5);

    /// How long to wait before the next try. Mostly, it only takes a moment.
    const SHORTEST_PAUSE: Duration = Duration::from_millis(2);
    const LONGEST_PAUSE: Duration = Duration::from_millis(20);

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
            self.accept_raw().await.map(Stream::new)
        }

        pub async fn accept_raw(&mut self) -> io::Result<NamedPipeServer> {
            let connected = self.waiting.connect().await;
            // Also after an error, because then this instance is used up.
            let next = create(&self.name, &self.user, false)?;
            let current = mem::replace(&mut self.waiting, next);
            connected.map(|()| current)
        }
    }

    /// Being first means that nobody can have put a pipe of their own in the way.
    fn create(name: &OsStr, user: &str, first: bool) -> io::Result<NamedPipeServer> {
        let mut options = ServerOptions::new();
        options.first_pipe_instance(first);
        windows::create_pipe(user, &options, name)
    }

    pub async fn connect(name: &Path) -> io::Result<Stream> {
        connect_raw(name).await.map(Stream::new)
    }

    pub async fn connect_raw(name: &Path) -> io::Result<NamedPipeClient> {
        let start = Instant::now();
        loop {
            match ClientOptions::new().open(name) {
                Ok(pipe) => {
                    if windows::owner(pipe.as_raw_handle())? != windows::user()? {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "the pipe of the Sepulkit host belongs to someone else",
                        ));
                    }
                    return Ok(pipe);
                }
                // The host is there, but someone else was faster.
                Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    if start.elapsed() > LONGEST_BUSY {
                        let problem = "it lets nobody in";
                        return Err(io::Error::new(io::ErrorKind::TimedOut, problem));
                    }
                    sleep((start.elapsed() / 8).clamp(SHORTEST_PAUSE, LONGEST_PAUSE)).await;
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
            let name = format!(r"\\.\pipe\sepulkit-test-{}", uuid::Uuid::now_v7());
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

        #[test]
        fn a_name_is_free_once_its_listener_has_settled() {
            // With a single one, it often works by luck.
            let names = [(); 100].map(|()| {
                let id = uuid::Uuid::now_v7();
                format!(r"\\.\pipe\sepulkit-test-{id}")
            });
            let [first, second] = [(); 2].map(|()| {
                let mut runtime = tokio::runtime::Builder::new_multi_thread();
                runtime.worker_threads(2).enable_all().build().unwrap()
            });
            // Somebody may never let go of it.
            let _handle = first.handle().clone();
            first.block_on(async {
                let mut listening = tokio::task::JoinSet::new();
                for name in &names {
                    let mut listener = Listener::bind(Path::new(name)).await.unwrap();
                    listening.spawn(async move { listener.accept().await.map(drop) });
                }
                // Now they wait.
                sleep(Duration::from_millis(20)).await;
                listening.shutdown().await;
                crate::pipe::settle().await;
            });
            first.shutdown_timeout(Duration::from_secs(5));
            second.block_on(async {
                let user = windows::user().unwrap();
                for name in &names {
                    create(OsStr::new(name), &user, true).unwrap();
                }
            });
        }

        #[tokio::test]
        async fn nobody_else_is_in_the_access_list() {
            let name = format!(r"\\.\pipe\sepulkit-test-{}", uuid::Uuid::now_v7());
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
pub(crate) mod system {
    use std::{fs, io, os::unix::fs::PermissionsExt, path::Path};

    use tokio::{
        net::{UnixListener, UnixStream},
        time::{Duration, Instant, sleep, timeout},
    };

    use super::Stream;
    use crate::frugal::Frugal;

    /// A connection is ready at once, because the host doesn't have to do anything for it. But if
    /// the host dies in this moment, macOS sometimes leaves one behind that never gets ready and
    /// never ends either.
    const LONGEST_CONNECT: Duration = Duration::from_secs(1);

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
                        "the path {} is too long for a socket. Set SEPULKIT_PIPE to a shorter one",
                        path.display()
                    ),
                ),
                _ => error,
            })?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
            Ok(Listener(listener))
        }

        pub async fn accept(&mut self) -> io::Result<Stream> {
            let stream = self.accept_raw().await?;
            Ok(Stream::new(Frugal::new(stream)))
        }

        pub async fn accept_raw(&mut self) -> io::Result<UnixStream> {
            loop {
                let (stream, _) = self.0.accept().await?;
                match check(&stream, "a client") {
                    // It has gone already. On macOS, nobody can say any more who it was.
                    Err(error) if error.kind() == io::ErrorKind::NotConnected => {}
                    checked => return checked.map(|()| stream),
                }
            }
        }
    }

    pub async fn connect(path: &Path) -> io::Result<Stream> {
        let stream = connect_raw(path).await?;
        Ok(Stream::new(Frugal::new(stream)))
    }

    pub async fn connect_raw(path: &Path) -> io::Result<UnixStream> {
        let start = Instant::now();
        let connected = loop {
            match timeout(LONGEST_CONNECT, UnixStream::connect(path)).await {
                // Too many others wait already. Linux says so at once, and lets nobody wait behind them.
                Ok(Err(error)) if error.kind() == io::ErrorKind::WouldBlock => {
                    if start.elapsed() > LONGEST_CONNECT {
                        break Err(io::ErrorKind::TimedOut.into());
                    }
                    sleep(Duration::from_millis(1)).await;
                }
                Ok(connected) => break connected,
                Err(_) => break Err(io::ErrorKind::ConnectionReset.into()),
            }
        };
        let checked = connected.and_then(|stream| {
            check(&stream, "the Sepulkit host")?;
            Ok(stream)
        });
        checked.map_err(|error| match error.kind() {
            // It was there, and now it's gone.
            io::ErrorKind::ConnectionReset | io::ErrorKind::NotConnected => {
                io::Error::new(io::ErrorKind::ConnectionRefused, error)
            }
            _ => error,
        })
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
            // One that has gone again before anybody could look at it doesn't disturb the next one.
            drop(connect(&path).await.unwrap());
            let (accepted, connected) = tokio::join!(listener.accept(), connect(&path));
            assert!(accepted.is_ok() && connected.is_ok());
        }

        /// A host can be so busy for a moment that too many wait for it. Nobody gives up because of that.
        #[cfg(target_os = "linux")]
        #[tokio::test]
        async fn whoever_comes_after_too_many_others_waits_as_well() {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("host.sock");
            let mut listener = Listener::bind(&path).await.unwrap();
            // They still wait there when they've gone.
            let full = loop {
                if let Err(error) = UnixStream::connect(&path).await {
                    break error;
                }
            };
            assert_eq!(full.kind(), io::ErrorKind::WouldBlock);
            let later = async {
                sleep(LONGEST_CONNECT / 10).await;
                listener.accept_raw().await
            };
            let (connected, accepted) = tokio::join!(connect(&path), later);
            assert!(connected.is_ok() && accepted.is_ok());

            let nobody = connect(&path).await.err().unwrap();
            assert_eq!(nobody.kind(), io::ErrorKind::TimedOut);
        }

        /// Without [`LONGEST_CONNECT`], somebody hangs within milliseconds on macOS.
        #[tokio::test(flavor = "multi_thread")]
        async fn nobody_waits_forever_for_a_host_that_dies_at_the_door() {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("host.sock");
            let clients = [(); 4].map(|()| {
                let path = path.clone();
                tokio::spawn(async move {
                    let start = Instant::now();
                    while start.elapsed() < Duration::from_millis(300) {
                        let connected = timeout(LONGEST_CONNECT * 10, connect(&path)).await;
                        let Err(error) = connected.expect("it waits forever") else {
                            continue;
                        };
                        assert!(
                            matches!(
                                error.kind(),
                                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                            ),
                            "{error:?}"
                        );
                    }
                })
            });
            while !clients.iter().all(|client| client.is_finished()) {
                drop(Listener::bind(&path).await.unwrap());
            }
            for client in clients {
                client.await.unwrap();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;

    use super::*;

    /// Even one piece can take longer than anybody's patience. The clock only goes on while everybody waits, so it
    /// doesn't matter how busy the computer is.
    #[tokio::test(start_paused = true)]
    async fn a_very_slow_line_only_takes_longer() {
        let (near, mut far) = tokio::io::duplex(8);
        let mut near = Counted::new(near);
        let traffic = near.traffic.clone();
        let left = || traffic.departures.last();
        let patience = Duration::from_millis(400);
        let slow = tokio::spawn(async move {
            let mut bytes = [0; 8];
            for _ in 0..10 {
                tokio::time::sleep(patience / 4).await;
                far.read_exact(&mut bytes).await.unwrap();
            }
            far
        });
        let start = now();
        let written = write_all(&mut near, &[1; 80], left, patience, |_| {});
        written.await.unwrap();
        assert!(now() - start > patience);

        // Now nobody reads any more. If the other side still says something, that's different.
        let _far = slow.await.unwrap();
        for is_there in [true, false] {
            let start = now();
            let talking = async {
                let until = start + if is_there { patience * 3 } else { patience / 2 };
                while now() < until {
                    tokio::time::sleep(patience / 4).await;
                    traffic.arrivals.note();
                }
            };
            let written = write_all(&mut near, &[1; 80], || traffic.last(), patience, |_| {});
            let (written, ()) = tokio::join!(written, talking);
            assert_eq!(written.unwrap_err().kind(), io::ErrorKind::TimedOut);
            assert_eq!(now() - start > patience * 3, is_there);
        }
    }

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
